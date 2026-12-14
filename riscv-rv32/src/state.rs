//! CPU privilege and CSR state. The C3/C6/P4 profiles retain their machine-mode-only behavior;
//! the S31 Linux profile (`Cpu::privileged`, set only by `new_esp32s31`) adds M/S/U privilege,
//! delegation and Sv32 translation (`mmu`). With `privileged` off every existing profile keeps
//! its exact previous behavior: `priv_mode` stays M, no S CSR is special, traps go to M only.

use std::collections::HashMap;

pub mod csr {
    /// The F extension's CSRs (RISC-V unprivileged ISA, F, "Floating-Point Control and Status Register").
    pub const FFLAGS: u32 = 0x001; pub const FRM: u32 = 0x002; pub const FCSR: u32 = 0x003;
    // Supervisor CSRs (RISC-V privileged ISA, "Supervisor CSRs"); the S31's are CLIC-mode
    // shaped (stvec reads mode 3, sie/sip inactive — see `csr_illegal`).
    pub const SSTATUS: u32 = 0x100; pub const SIE: u32 = 0x104; pub const STVEC: u32 = 0x105;
    pub const SCOUNTEREN: u32 = 0x106; pub const SSCRATCH: u32 = 0x140; pub const SEPC: u32 = 0x141;
    pub const SCAUSE: u32 = 0x142; pub const STVAL: u32 = 0x143; pub const SIP: u32 = 0x144;
    pub const SATP: u32 = 0x180;
    pub const MCOUNTEREN: u32 = 0x306; pub const MCOUNTINHIBIT: u32 = 0x320;
    pub const TIME: u32 = 0xC01; pub const TIMEH: u32 = 0xC81;
    pub const MSTATUS: u32 = 0x300; pub const MISA: u32 = 0x301; pub const MIE: u32 = 0x304;
    pub const MTVEC: u32 = 0x305; pub const MEDELEG: u32 = 0x302; pub const MIDELEG: u32 = 0x303;
    pub const MSCRATCH: u32 = 0x340; pub const MEPC: u32 = 0x341;
    pub const MCAUSE: u32 = 0x342; pub const MTVAL: u32 = 0x343; pub const MIP: u32 = 0x344;
    pub const MCYCLE: u32 = 0xB00; pub const MINSTRET: u32 = 0xB02;
    pub const MCYCLEH: u32 = 0xB80; pub const MINSTRETH: u32 = 0xB82;
    pub const MVENDORID: u32 = 0xF11; pub const MARCHID: u32 = 0xF12; pub const MIMPID: u32 = 0xF13;
    pub const MHARTID: u32 = 0xF14;
    /// The unprivileged counters (RISC-V unprivileged ISA, "Zicntr"): read-only shadows of
    /// mcycle and minstret.
    pub const CYCLE: u32 = 0xC00; pub const INSTRET: u32 = 0xC02;
    pub const CYCLEH: u32 = 0xC80; pub const INSTRETH: u32 = 0xC82;
    /// Espressif performance counters. The machine-mode set is what `esp_cpu_get_cycle_count`
    /// uses; the user-mode alias at 0x802 is what the ROM's `ets_delay_us` busy-waits on.
    pub const MPCER: u32 = 0x7E0; pub const MPCMR: u32 = 0x7E1; pub const MPCCR: u32 = 0x7E2;
    pub const PCER_U: u32 = 0x800; pub const PCMR_U: u32 = 0x801; pub const PCCR_U: u32 = 0x802;
    /// CLIC (RISC-V "Core-Local Interrupt Controller" specification): the hardware-vectoring table
    /// base, and the ESP32-P4 rev < 3's `mintstatus`, which sits at 0x346 instead of 0xFB1
    /// (ESP-IDF v5.5.3 riscv/include/esp_private/interrupt_clic.h:46-58).
    pub const MTVT: u32 = 0x307; pub const MINTSTATUS_P4: u32 = 0x346;
    /// The specification's `mintstatus` and `mintthresh`, as on the ESP32-P4 rev >= 3
    /// (ESP-IDF v5.5.4 riscv/include/esp_private/interrupt_clic.h:60-66).
    /// S31 uses the same placement (IDF v6.1 soc/esp32s31/include/soc/interrupt_reg.h,
    /// INTTHRESH_STANDARD=1, and riscv/include/riscv/csr_clic.h).
    pub const MINTSTATUS: u32 = 0xFB1; pub const MINTTHRESH: u32 = 0x347;
    /// ESP32-P4 EXT_ILL: why the last illegal-instruction trap was taken
    /// (ESP-IDF v5.5.3 `components/riscv/vectors.S`, `EXT_ILL_CSR`).
    pub const EXT_ILL: u32 = 0x7F0;
    /// mext_pie_status: the PIE extension's Off/Initial/Clean/Dirty state in bits 1:0, reset Off
    /// (ESP32-P4 TRM, Register 2.65; ESP-IDF v5.5.4 riscv/include/riscv/csr_pie.h `CSR_PIE_STATE_REG`).
    pub const MEXT_PIE_STATUS: u32 = 0x7F2;
    /// mhwloop_state_reg: the hardware loops' Off/Initial/Clean/Dirty state in bits 1:0 and URW in
    /// bit 2, reset 0 (ESP32-P4 TRM, Registers 2.64/2.86; ESP-IDF v5.5.4
    /// riscv/include/riscv/csr_hwlp.h `CSR_HWLP_STATE_REG`).
    pub const MHWLOOP_STATE: u32 = 0x7F1;
    /// mhwloop0_start_addr: loop 0's start, end and count, then loop 1's at 0x7C9-0x7CB (ESP32-P4
    /// TRM 2.7.1.6, Registers 2.79-2.84; csr_hwlp.h `CSR_LOOP0_START_ADDR` ...).
    pub const MHWLOOP0_START: u32 = 0x7C6;
    /// uhwloop0_start_addr: the user-mode view of the same six registers at 0x8C0-0x8C5, and
    /// uhwloop_state_reg at 0x8C6, "physically the same as mhwloop_state_reg" (TRM Registers 2.87-2.93).
    pub const UHWLOOP0_START: u32 = 0x8C0;
    pub const UHWLOOP_STATE: u32 = 0x8C6;
}

/// EXT_ILL reason bits (ESP-IDF v5.5.3 `components/riscv/vectors.S`, `EXT_ILL_RSN_*`).
pub mod ext_ill {
    pub const FPU: u32 = 1; pub const HWLP: u32 = 2; pub const PIE: u32 = 4;
}

pub mod exc {
    pub const INSN_MISALIGNED: u32 = 0; pub const INSN_ACCESS_FAULT: u32 = 1;
    pub const ILLEGAL_INSN: u32 = 2; pub const BREAKPOINT: u32 = 3;
    pub const LOAD_MISALIGNED: u32 = 4; pub const LOAD_ACCESS_FAULT: u32 = 5;
    pub const STORE_MISALIGNED: u32 = 6; pub const STORE_ACCESS_FAULT: u32 = 7;
    pub const ECALL_U: u32 = 8; pub const ECALL_S: u32 = 9; pub const ECALL_M: u32 = 11;
    pub const INSN_PAGE_FAULT: u32 = 12; pub const LOAD_PAGE_FAULT: u32 = 13;
    pub const STORE_PAGE_FAULT: u32 = 15;
}

/// Privilege levels (RISC-V privileged ISA, "Machine-Level ISA": U=0, S=1, M=3; 2 is reserved
/// and WARL-mapped to U where it appears in MPP).
pub mod privilege {
    pub const USER: u32 = 0; pub const SUPERVISOR: u32 = 1; pub const MACHINE: u32 = 3;
}

/// `mcause` in CLIC mode: the interrupt bit, MINHV (a vector-table fetch is in progress), MPP and
/// MPIE (aliases of mstatus's), MPIL (the interrupt level before the trap), a 12-bit cause
/// (ESP-IDF v5.5.3 riscv/include/esp_private/vectors_const.h; CLIC specification, "mcause").
pub mod mcause {
    pub const INTERRUPT: u32 = 1 << 31; pub const MINHV: u32 = 1 << 30;
    pub const MPP: u32 = 3 << 28; pub const MPIE: u32 = 1 << 27;
    pub const MPIL_SHIFT: u32 = 16; pub const MPIL: u32 = 0xff << 16;
    pub const CODE: u32 = 0xfff;
}

pub mod mstatus {
    // Bit positions per ESP-IDF v5.5.4 riscv/include/riscv/encoding.h:33-50 (MSTATUS_SIE ..
    // MSTATUS_TSR) and :64-74 (SSTATUS_* aliases of the same bits).
    pub const SIE: u32 = 1 << 1;
    pub const MIE: u32 = 1 << 3;
    pub const SPIE: u32 = 1 << 5;
    pub const MPIE: u32 = 1 << 7;
    pub const SPP: u32 = 1 << 8;
    pub const MPP: u32 = 3 << 11;
    pub const MPRV: u32 = 1 << 17;
    pub const SUM: u32 = 1 << 18;
    pub const MXR: u32 = 1 << 19;
    pub const TVM: u32 = 1 << 20;
    pub const TW: u32 = 1 << 21;
    pub const TSR: u32 = 1 << 22;
    /// The bits `sstatus` exposes/writes (privileged ISA, "`sstatus` Register"): SIE, SPIE,
    /// SPP, FS, SUM, MXR readable; XS and SD read-only alongside.
    pub const SSTATUS_WRITE: u32 = SIE | SPIE | SPP | FS | SUM | MXR;
    pub const SSTATUS_READ: u32 = SSTATUS_WRITE | XS | SD;
    /// FP unit status, Off/Initial/Clean/Dirty, and SD = some state Dirty (RISC-V privileged ISA
    /// v1.13, "Extension Context Status in mstatus Register"). Modelled only on a core with F.
    pub const FS: u32 = 3 << 13;
    pub const FS_INITIAL: u32 = 1 << 13;
    pub const FS_CLEAN: u32 = 2 << 13;
    pub const FS_DIRTY: u32 = 3 << 13;
    pub const SD: u32 = 1 << 31;
    /// The custom extensions' combined state, read-only (ESP32-P4 TRM, mstatus.XS): the larger of
    /// `mext_pie_status` and `mhwloop_state_reg` (Off < Initial < Clean < Dirty), on a core that
    /// has either.
    pub const XS: u32 = 3 << 15;
}

/// Reset vector: the C3 and the C6 start executing in the mask ROM.
pub const RESET_VECTOR: u32 = 0x4000_0000;
/// `misa` for the two cores: RV32IMC (bits I|M|C, MXL=1) and RV32IMAC.
pub const MISA_RV32IMC: u32 = 0x4000_1104;
pub const MISA_RV32IMAC: u32 = 0x4000_1105;
/// `misa` bit F: the core decodes and executes RV32F and its compressed loads and stores.
pub const MISA_F: u32 = 1 << 5;
/// `misa` bits S and U (privileged ISA, "misa Register"): supervisor and user modes. Set only
/// by the privileged S31 profile; every other profile's `misa` is unchanged.
pub const MISA_S: u32 = 1 << 18; pub const MISA_U: u32 = 1 << 20;
/// RV32IMAFC, the ESP32-P4's ISA without its custom extensions (ESP-IDF v5.5.3
/// `tools/cmake/toolchain-esp32p4.cmake`). Whether silicon also sets X is not known.
pub const MISA_RV32IMAFC: u32 = MISA_RV32IMAC | MISA_F;

pub struct Cpu {
    pub pc: u32,
    pub x: [u32; 32],
    pub mstatus: u32,
    pub mtvec: u32,
    pub mepc: u32,
    pub mcause: u32,
    pub mtval: u32,
    pub mie: u32,
    pub mscratch: u32,
    /// Current privilege (`privilege::{USER,SUPERVISOR,MACHINE}`). Older profiles stay in M:
    /// nothing below ever changes it unless `privileged`.
    pub priv_mode: u32,
    /// True only for the S31 profile: enables S/U modes, delegation, Sv32 (`mmu`) and the
    /// strict CSR-legality checks. Off (every other chip) the core is byte-identical to the
    /// M-only core: same `misa`, same trap entry, same CSR fall-through to `csr_other`.
    pub privileged: bool,
    pub stvec: u32,
    pub sepc: u32,
    pub scause: u32,
    pub stval: u32,
    pub sscratch: u32,
    pub satp: u32,
    pub medeleg: u32,
    pub mideleg: u32,
    pub scounteren: u32,
    /// Architecturally pending standard interrupts (privileged ISA, `mip`): only the S bits
    /// (SSIP/STIP/SEIP, 0x222) are writable; ESP CLIC lines still arrive through `irq`.
    pub mip: u32,
    /// CLIC supervisor interrupt level, mirrored by scause.SPIL on an S-mode interrupt.
    pub sil: u32,
    /// sintthresh: S-mode CLIC interrupts are taken only above it (and above `sil`). Nothing
    /// on the S31 writes it in this model (the S apertures alias the one CLIC bank), so it
    /// stays 0 in firmware runs; the gate is unit-tested by setting the field directly.
    pub sintthresh: u32,
    pub mcounteren: u32,
    /// the Sv32 TLB (`mmu`)
    pub tlb: crate::mmu::Tlb,
    /// Host-facing scheduling work. This remains monotonic across reset and includes skipped idle
    /// cycles so existing run statistics keep their meaning.
    pub insn_count: u64,
    /// Architecturally retired instructions. Traps accepted between instructions and trapping
    /// instructions do not increment this counter.
    pub retired_count: u64,
    /// Architectural cycles, including timing-only advancement while no instruction retires.
    pub cycle_count: u64,
    /// Counter bases at the last reset. Guest counters restart at zero while the host-facing
    /// monotonic counters do not.
    pub cycle_base: u64,
    pub instret_base: u64,
    /// halted by WFI until the SoC raises a line
    pub waiting: bool,
    /// the line the SoC's interrupt controller wants taken, if any (`Core::set_irq`)
    pub irq: Option<u32>,
    /// which ISA `misa` reports: IMC on the C3, IMAC on the C6 (execution accepts A on both).
    /// F here is what enables the F extension, so a core without it decodes F encodings as illegal.
    pub misa: u32,
    /// extensions `misa` cannot show (`decode::ISA_ZB`, `decode::ISA_ZC`), OR-ed into it for the
    /// decoder (`isa`); none on the C3, C6 and P4, so they decode exactly as before
    pub isa_ext: u32,
    /// the core has the ESP32-P4's EXT_ILL CSR (0x7F0); without it 0x7F0 is an unmodelled CSR
    pub has_ext_ill: bool,
    /// f0-f31 as binary32 bit patterns (FLEN = 32, so no NaN-boxing)
    pub f: [u32; 32],
    /// frm in bits 7:5, the accrued flags in bits 4:0; bits 31:8 read zero
    pub fcsr: u32,
    /// EXT_ILL's value, when `has_ext_ill`
    pub ext_ill: u32,
    /// EXT_ILL flags every FP instruction taken with FS = Off, FLW/FSW, their compressed forms and
    /// the FP CSRs included, as on the ESP32-P4 rev >= 3. Without it those are left unflagged
    /// (SOC_CPU_HAS_FPU_EXT_ILL_BUG, rev < 3) and IDF's `vectors.S` decodes `mtval` for them.
    pub ext_ill_all_fp: bool,
    /// `cycle`/`instret` (Zicntr) read the machine counters; without it they are unmodelled CSRs,
    /// as they always were on the C3 and C6, which read the cycle count from MPCCR
    pub user_counters: bool,
    /// CLIC mode exists (`mtvec` mode 3, `mtvt`, `mintstatus`, levels): the SoC presents the
    /// candidate as `line | level << 8 | SHV << 16` (`exec::CLIC_IRQ_*`). Without it the presented
    /// value is a line the SoC has already arbitrated, as on the C3 and C6.
    pub clic: bool,
    /// the CLIC is the specification's: the threshold is the `mintthresh` CSR and `mintstatus`
    /// sits at 0xFB1, as on the ESP32-P4 rev >= 3. Without it the SoC applies a memory-mapped
    /// threshold and `mintstatus` is at 0x346, as on rev < 3.
    pub clic_std: bool,
    /// Interrupts always vector to `mtvec + 4*line`, whatever mtvec's mode bits say (the ESP32-C6
    /// LP core: its start.S writes the bare table base and entry 30 is the interrupt handler).
    /// Off everywhere else, where vectoring is mtvec mode 1 as the privileged spec describes.
    pub vec_always: bool,
    /// mintthresh.th when `clic_std`: an interrupt is taken only above it (and above `mil`)
    pub mintthresh: u32,
    /// the hardware-vectoring table base (CSR 0x307), 64-byte aligned
    pub mtvt: u32,
    /// what mhartid reads: which core of the chip this is; a reset keeps it
    pub hartid: u32,
    /// mintstatus.mil: the level of the interrupt being handled, 0 outside any handler
    pub mil: u32,
    /// CLINT mode (mtvec mode 0/1) on a CLIC core: the level each open trap interrupted, restored by its `mret`. Hidden
    /// state, because mcause there reads as written and has no MPIL field software would preserve.
    pub clint_levels: Vec<u32>,
    /// the address an `lr.w` reserved, until the next `sc.w`
    pub reservation: Option<u32>,
    /// pcs the machine intercepts (stubs, probes), as a bloom over `emu_core::pc_bit`: `run` stops there
    pub boundary_bloom: u64,
    /// CSRs we do not model: read back what was written, like the SoC's unknown registers
    pub csr_other: HashMap<u32, u32>,
    /// PIE (Xespv2p2, `decode::ISA_PIE`) state: the eight 128-bit Q registers, lane 0 in the low
    /// bits; SAR (6 bits), SAR_BYTE (4 bits), CFG (ESP32-P4 TRM 4.4.1) and mext_pie_status.STATE.
    pub q: [u128; 8],
    pub pie_sar: u32,
    pub pie_sar_byte: u32,
    pub pie_cfg: u32,
    pub pie_state: u32,
    /// Hardware-loop (Xesploop, `decode::ISA_HWLP`) state, ESP32-P4 TRM 2.7.1: per loop (0, 1)
    /// the start and end (the last instruction's address) and the 24-bit count; and
    /// mhwloop_state_reg's STATE (bits 1:0) and URW (bit 2).
    pub hwlp_start: [u32; 2],
    pub hwlp_end: [u32; 2],
    pub hwlp_count: [u32; 2],
    pub hwlp_state: u32,
    /// decoded blocks (`block`, EX265); kept across a reset, but emptied by it
    pub blocks: crate::block::Blocks,
}

impl Default for Cpu {
    fn default() -> Self { Self::new() }
}

impl Cpu {
    pub fn new() -> Self {
        Cpu {
            pc: RESET_VECTOR, x: [0; 32],
            mstatus: 0x1800,          // MPP = machine
            mtvec: 0, mepc: 0, mcause: 0, mtval: 0, mie: 0, mscratch: 0,
            priv_mode: privilege::MACHINE, privileged: false,
            stvec: 0, sepc: 0, scause: 0, stval: 0, sscratch: 0, satp: 0,
            medeleg: 0, mideleg: 0, scounteren: 0, mip: 0, sil: 0, sintthresh: 0, mcounteren: 0, tlb: crate::mmu::Tlb::default(),
            insn_count: 0, retired_count: 0, cycle_count: 0, cycle_base: 0, instret_base: 0, waiting: false, irq: None, misa: MISA_RV32IMC, isa_ext: 0,
            has_ext_ill: false, f: [0; 32], fcsr: 0, ext_ill: 0, ext_ill_all_fp: false, user_counters: false, clic: false, clic_std: false, vec_always: false, mintthresh: 0, mtvt: 0, hartid: 0, mil: 0, clint_levels: Vec::new(), reservation: None, boundary_bloom: 0, csr_other: HashMap::new(),
            q: [0; 8], pie_sar: 0, pie_sar_byte: 0, pie_cfg: 0, pie_state: 0,
            hwlp_start: [0; 2], hwlp_end: [0; 2], hwlp_count: [0; 2], hwlp_state: 0, blocks: crate::block::Blocks::default(),
        }
    }
    pub fn new_rv32imac() -> Self { let mut c = Cpu::new(); c.misa = MISA_RV32IMAC; c }
    /// An ESP32-P4 HP core: RV32IMAFC with EXT_ILL and the Zicntr counters, which IDF reads the
    /// cycle count from (`rdcycle`, ESP-IDF v5.5.3 riscv/include/riscv/rv_utils.h:106-108). Its
    /// hardware loops (Xesploop, `decode::ISA_HWLP`; ESP32-P4 TRM v1.x 2.7.1, which IDF uses
    /// with SOC_CPU_HAS_HWLOOP) are modelled; PIE (Xesppie) is not and decodes as illegal. FS is
    /// Off at reset, as on any core with F.
    pub fn new_esp32p4() -> Self { let mut c = Cpu::new(); c.misa = MISA_RV32IMAFC; c.isa_ext = crate::decode::ISA_HWLP; c.has_ext_ill = true; c.user_counters = true; c.clic = true; c }
    /// An ESP32-P4 rev >= 3 HP core: the same, with the specification's CLIC CSRs and EXT_ILL
    /// flagging every FP instruction ("The FPU_EXT_ILL bug was fixed on revision 3.0 and higher",
    /// ESP-IDF v5.5.4 riscv/vectors.S:279).
    pub fn new_esp32p4_rev3() -> Self { let mut c = Cpu::new_esp32p4(); c.clic_std = true; c.ext_ill_all_fp = true; c }
    /// S31's RV32IMAFC subset and standard CLIC CSRs (IDF v6.1 soc_caps.h, interrupt_reg.h).
    /// A subset of PIE (Xespv2p2, `decode::ISA_PIE`) and the hardware loops (Xesploop,
    /// `decode::ISA_HWLP`) are modelled. The SoC supplies its own reset PC. This is the one
    /// profile with `privileged`: M/S/U modes, delegation and Sv32, so OpenSBI's fw_dynamic
    /// coldboot lottery finds an `S` hart (the M-only profile spun in `wait_for_coldboot`,
    /// docs/evidence/s31-mpll-stretch). Every other constructor leaves `privileged` off.
    pub fn new_esp32s31() -> Self {
        // IDF v6.1 lazy-FPU applies the FLW/FSW opcode workaround only under
        // SOC_CPU_HAS_FPU_EXT_ILL_BUG && CONFIG_ESP32P4_SELECTS_REV_LESS_V3
        // (components/riscv/vectors.S). An S31 build never takes that branch, so
        // EXT_ILL.FPU must be set for FP memory ops, as on P4 rev >= 3.
        // Zba/Zbb/Zbs and Zcb/Zcmp: IDF master builds the S31 with
        // -march=rv32imafcb_zicsr_zifencei_zcb_zcmp_zcmt_xesploop_xespv (Zcmt is not modelled).
        let mut c = Cpu::new(); c.misa = MISA_RV32IMAFC | MISA_S | MISA_U; c.isa_ext = crate::decode::ISA_ZB | crate::decode::ISA_ZC | crate::decode::ISA_PIE | crate::decode::ISA_HWLP; c.has_ext_ill = true; c.ext_ill_all_fp = true; c.user_counters = true; c.clic = true; c.clic_std = true; c.privileged = true; c
    }

    pub fn reset(&mut self) {
        // `insn_count` is the emulator's own monotonic counter — it drives the run statistics and
        // the trace, so a chip reset must not rewind it (a reset that did made the browser UI
        // report a negative instruction rate). The architectural cycle counter is separately
        // monotonic and firmware reads its reset-relative value.
        let (insns, retired, cycles, misa, ext_ill, counters, clic, clic_std, hart, bloom) = (self.insn_count, self.retired_count, self.cycle_count, self.misa, self.has_ext_ill, self.user_counters, self.clic, self.clic_std, self.hartid, self.boundary_bloom);
        let (all_fp, isa_ext, vec_always, privileged) = (self.ext_ill_all_fp, self.isa_ext, self.vec_always, self.privileged);
        let mut blocks = std::mem::take(&mut self.blocks);
        blocks.flush();
        *self = Cpu::new();
        self.blocks = blocks;
        self.insn_count = insns; self.retired_count = retired; self.cycle_count = cycles;
        self.cycle_base = cycles; self.instret_base = retired;
        self.misa = misa; self.has_ext_ill = ext_ill; self.user_counters = counters; self.clic = clic; self.clic_std = clic_std; self.hartid = hart; self.boundary_bloom = bloom; self.ext_ill_all_fp = all_fp; self.isa_ext = isa_ext; self.vec_always = vec_always; self.privileged = privileged;
    }

    /// The ISA word the decoder takes: `misa` and `isa_ext`.
    #[inline(always)]
    pub fn isa(&self) -> u32 { self.misa | self.isa_ext }
    #[inline(always)]
    pub fn has_f(&self) -> bool { self.misa & MISA_F != 0 }
    #[inline(always)]
    pub fn has_pie(&self) -> bool { self.isa_ext & crate::decode::ISA_PIE != 0 }
    #[inline(always)]
    pub fn has_hwlp(&self) -> bool { self.isa_ext & crate::decode::ISA_HWLP != 0 }
    /// Set mext_pie_status.STATE and mirror it in mstatus.XS (ESP32-P4 TRM, Register 2.65).
    pub fn set_pie_state(&mut self, state: u32) { self.pie_state = state & 3; self.update_xs(); }
    /// Set mhwloop_state_reg.STATE, keeping URW (TRM Register 2.86), and mirror it in mstatus.XS.
    pub fn set_hwlp_state(&mut self, state: u32) { self.hwlp_state = (self.hwlp_state & !3) | (state & 3); self.update_xs(); }
    /// mstatus.XS = the larger of the PIE and HWLP states, SD following FS and XS (ESP32-P4 TRM,
    /// mstatus.SD/XS).
    fn update_xs(&mut self) {
        let xs = self.pie_state.max(self.hwlp_state & 3) << 15;
        let dirty = xs == mstatus::XS || self.mstatus & mstatus::FS == mstatus::FS_DIRTY;
        self.mstatus = (self.mstatus & !(mstatus::XS | mstatus::SD)) | xs | if dirty { mstatus::SD } else { 0 };
    }
    /// CFG as written by esp.movx.w.cfg: vxsat_en (8), vxrm (7:4), mis_ld (1) and mis_st (0) are
    /// writable; rm_exc (3) and vxsat (2) are read-only; 31:9 are reserved (ESP32-P4 TRM, Register 4.1).
    pub fn write_pie_cfg(&mut self, v: u32) { self.pie_cfg = (v & 0x1f3) | (self.pie_cfg & 0xc); }
    /// CFG as esp.movx.r.cfg reads it: reading clears vxsat (ESP32-P4 TRM 4.4.4).
    pub fn read_pie_cfg(&mut self) -> u32 { let v = self.pie_cfg; self.pie_cfg &= !4; v }
    /// FS = Off: every F instruction and FP CSR access is illegal (privileged ISA v1.13,
    /// "Extension Context Status in mstatus Register").
    #[inline(always)]
    pub fn fs_off(&self) -> bool { self.mstatus & mstatus::FS == 0 }
    /// Any write to an f register or to fcsr makes the FP state Dirty, and SD follows.
    #[inline(always)]
    pub fn set_fs_dirty(&mut self) { self.mstatus |= mstatus::FS_DIRTY | mstatus::SD; }
    /// OR exception flags into fflags; any raised flag is a write to fcsr.
    #[inline(always)]
    pub fn accrue_fflags(&mut self, flags: u32) { if flags != 0 { self.fcsr |= flags; self.set_fs_dirty(); } }

    #[inline(always)]
    pub fn get(&self, r: u8) -> u32 { self.x[r as usize] }
    #[inline(always)]
    pub fn set(&mut self, r: u8, v: u32) { if r != 0 { self.x[r as usize] = v; } }

    #[inline(always)]
    pub fn mie_enabled(&self) -> bool { self.mstatus & mstatus::MIE != 0 }

    pub fn read_csr(&mut self, n: u32) -> u32 {
        use csr::*;
        if self.privileged { if let Some(v) = self.read_priv_csr(n) { return v; } }
        match n {
            MSTATUS => self.mstatus,
            MISA => self.misa,
            MIE => self.mie,
            MTVEC => self.mtvec,
            MSCRATCH => self.mscratch,
            MEPC => self.mepc,
            MCAUSE if self.clic_mode() => self.clic_mcause(),
            MCAUSE => self.mcause,
            MTVAL => self.mtval,
            MTVT if self.clic => self.mtvt,
            MINTSTATUS_P4 if self.clic && !self.clic_std => self.mil << 24,
            MINTSTATUS if self.clic_std => self.mil << 24,
            MINTTHRESH if self.clic_std => self.mintthresh,
            MIP => 0,                               // the SoC's INTC holds pending state, not `mip`
            MCYCLE | MPCCR | PCCR_U => self.cycle_count.wrapping_sub(self.cycle_base) as u32,
            MCYCLEH => (self.cycle_count.wrapping_sub(self.cycle_base) >> 32) as u32,
            MINSTRET => self.retired_count.wrapping_sub(self.instret_base) as u32,
            MINSTRETH => (self.retired_count.wrapping_sub(self.instret_base) >> 32) as u32,
            CYCLE if self.user_counters => self.cycle_count.wrapping_sub(self.cycle_base) as u32,
            CYCLEH if self.user_counters => (self.cycle_count.wrapping_sub(self.cycle_base) >> 32) as u32,
            INSTRET if self.user_counters => self.retired_count.wrapping_sub(self.instret_base) as u32,
            INSTRETH if self.user_counters => (self.retired_count.wrapping_sub(self.instret_base) >> 32) as u32,
            MVENDORID => 0, MARCHID => 0, MIMPID => 0, MHARTID => self.hartid,
            FFLAGS if self.has_f() => self.fcsr & 0x1f,
            FRM if self.has_f() => (self.fcsr >> 5) & 7,
            FCSR if self.has_f() => self.fcsr,
            EXT_ILL if self.has_ext_ill => self.ext_ill,
            MEXT_PIE_STATUS if self.has_pie() => self.pie_state,
            MHWLOOP_STATE if self.has_hwlp() => self.hwlp_state,
            UHWLOOP_STATE if self.has_hwlp() => self.hwlp_state & 3,
            0x7C6..=0x7CB | 0x8C0..=0x8C5 if self.has_hwlp() => {
                let k = (n - if n < UHWLOOP0_START { MHWLOOP0_START } else { UHWLOOP0_START }) as usize;
                [self.hwlp_start, self.hwlp_end, self.hwlp_count][k % 3][k / 3]
            }
            _ => self.csr_other.get(&n).copied().unwrap_or(0),
        }
    }

    pub fn write_csr(&mut self, n: u32, v: u32) {
        use csr::*;
        if self.privileged && self.write_priv_csr(n, v) { return; }
        match n {
            // FS is writable and SD read-only on a core with F; without F, mstatus keeps whatever
            // was written, as it always has on the C3 and C6.
            MSTATUS if self.has_f() => {
                let sd = if v & mstatus::FS == mstatus::FS_DIRTY { mstatus::SD } else { 0 };
                self.mstatus = (v & !mstatus::SD) | sd;
                // XS is read-only, the PIE and HWLP states' mirror
                if self.has_pie() || self.has_hwlp() { self.update_xs(); }
            }
            MSTATUS => self.mstatus = v,
            FFLAGS if self.has_f() => { self.fcsr = (self.fcsr & !0x1f) | (v & 0x1f); self.set_fs_dirty(); }
            FRM if self.has_f() => { self.fcsr = (self.fcsr & 0x1f) | ((v & 7) << 5); self.set_fs_dirty(); }
            FCSR if self.has_f() => { self.fcsr = v & 0xff; self.set_fs_dirty(); }
            EXT_ILL if self.has_ext_ill => self.ext_ill = v,
            MEXT_PIE_STATUS if self.has_pie() => self.set_pie_state(v),
            MHWLOOP_STATE if self.has_hwlp() => { self.hwlp_state = v & 4; self.set_hwlp_state(v); }
            UHWLOOP_STATE if self.has_hwlp() => self.set_hwlp_state(v),
            // a write makes the state Dirty (TRM Register 2.64); the caller has trapped it when Off
            0x7C6..=0x7CB | 0x8C0..=0x8C5 if self.has_hwlp() => {
                let k = (n - if n < UHWLOOP0_START { MHWLOOP0_START } else { UHWLOOP0_START }) as usize;
                match k % 3 { 0 => self.hwlp_start[k / 3] = v, 1 => self.hwlp_end[k / 3] = v, _ => self.hwlp_count[k / 3] = v & 0xff_ffff }
                self.set_hwlp_state(3);
            }
            MIE => self.mie = v,
            MTVEC => self.mtvec = v,
            MSCRATCH => self.mscratch = v,
            MEPC => self.mepc = v & !1,
            // MPP and MPIE are mstatus's own bits seen through mcause (CLIC specification, "mcause")
            MCAUSE if self.clic_mode() => {
                self.mcause = v & (mcause::INTERRUPT | mcause::MINHV | mcause::MPIL | mcause::CODE);
                self.mstatus = (self.mstatus & !(mstatus::MPP | mstatus::MPIE)) | ((v & mcause::MPP) >> 17) | ((v & mcause::MPIE) >> 20);
            }
            MCAUSE => self.mcause = v,
            MTVAL => self.mtval = v,
            MTVT if self.clic => self.mtvt = v & !0x3f,
            MINTSTATUS_P4 if self.clic && !self.clic_std => {}
            MINTSTATUS if self.clic_std => {}
            MINTTHRESH if self.clic_std => self.mintthresh = v & 0xff,
            // a write moves the guest-visible counter; the emulator's own count stays monotonic
            MCYCLE | MPCCR | PCCR_U => { let c = self.cycle_count.wrapping_sub(self.cycle_base) & !0xffff_ffff | v as u64; self.cycle_base = self.cycle_count.wrapping_sub(c); }
            MCYCLEH => { let c = self.cycle_count.wrapping_sub(self.cycle_base) & 0xffff_ffff | ((v as u64) << 32); self.cycle_base = self.cycle_count.wrapping_sub(c); }
            MINSTRET => { let c = self.retired_count.wrapping_sub(self.instret_base) & !0xffff_ffff | v as u64; self.instret_base = self.retired_count.wrapping_sub(c); }
            MINSTRETH => { let c = self.retired_count.wrapping_sub(self.instret_base) & 0xffff_ffff | ((v as u64) << 32); self.instret_base = self.retired_count.wrapping_sub(c); }
            MISA | MIP | MVENDORID | MARCHID | MIMPID | MHARTID => {}   // read-only
            CYCLE | CYCLEH | INSTRET | INSTRETH if self.user_counters => {}
            _ => { self.csr_other.insert(n, v); }
        }
    }

    /// mcause as CLIC mode shows it: MPP and MPIE read through from mstatus.
    fn clic_mcause(&self) -> u32 { self.mcause | ((self.mstatus & mstatus::MPP) << 17) | ((self.mstatus & mstatus::MPIE) << 20) }

    /// `mtvec` mode 3: CLIC mode.
    #[inline(always)]
    pub fn clic_mode(&self) -> bool { self.clic && self.mtvec & 3 == 3 }

    /// Enter the trap handler. `cause` has bit 31 set for interrupts; `tval` goes to `mtval`.
    /// `mtvec` mode 1 vectors interrupts to `base + 4*line` — how the C3 dispatches its 31 lines —
    /// while exceptions always enter at the base (a `vec_always` core vectors interrupts in any
    /// mode). In CLIC mode an exception enters at the
    /// 64-byte-aligned base and records the current level in MPIL; the level does not change.
    pub fn trap(&mut self, cause: u32, tval: u32, epc: u32) {
        if self.privileged { self.trap_priv(cause, tval, epc, None); return; }
        self.trap_m(cause, tval, epc);
    }

    /// The machine-mode trap entry, as every profile without the privileged profile takes it
    /// (and as the privileged profile takes a non-delegated trap).
    fn trap_m(&mut self, cause: u32, tval: u32, epc: u32) {
        // An SC after the handler returns must not succeed over the handler's own stores; the
        // P4's IDF vectors issue no SC to break the reservation, so the trap does.
        if self.clic { self.reservation = None; }
        self.mepc = epc;
        // Every trap pushes, so each `mret` (exception or interrupt) pops its own. Capped: a handler that never returns
        // must not grow it without bound.
        if self.clic && !self.clic_mode() {
            if self.clint_levels.len() >= 32 { self.clint_levels.remove(0); }
            self.clint_levels.push(self.mil);
        }
        self.mcause = if self.clic_mode() { (cause & (mcause::INTERRUPT | mcause::CODE)) | self.mil << mcause::MPIL_SHIFT } else { cause };
        self.mtval = tval;
        let mpie = if self.mstatus & mstatus::MIE != 0 { mstatus::MPIE } else { 0 };
        self.mstatus = (self.mstatus & !(mstatus::MIE | mstatus::MPIE)) | mpie | mstatus::MPP;
        let base = if self.clic_mode() { self.mtvec & !0x3f } else { self.mtvec & !3 };
        self.pc = if cause & 0x8000_0000 != 0 && (self.mtvec & 3 == 1 || self.vec_always) {
            base.wrapping_add(4 * (cause & 0x1f))
        } else {
            base
        };
        self.waiting = false;
    }

    /// `mret`: restore the interrupt-enable bit and jump back; with a CLIC the level comes back
    /// from mcause.MPIL.
    pub fn mret(&mut self) {
        let mpp = (self.mstatus & mstatus::MPP) >> 11;
        if self.clic_mode() { self.mil = (self.mcause & mcause::MPIL) >> mcause::MPIL_SHIFT; }
        // CLINT mode on a CLIC core keeps the level too (exec.rs), in hidden state pushed by `trap`.
        else if self.clic { if let Some(l) = self.clint_levels.pop() { self.mil = l; } }
        let mpie = self.mstatus & mstatus::MPIE != 0;
        self.mstatus = (self.mstatus & !mstatus::MIE) | if mpie { mstatus::MIE } else { 0 } | mstatus::MPIE;
        if self.privileged {
            // Privileged ISA, `mret`: privilege becomes MPP (the reserved 2 reads as U), MPP is
            // cleared, and leaving M clears MPRV. The M-only profiles never reach this (their
            // priv_mode and MPP handling above is exactly as before).
            self.priv_mode = if mpp == 2 { privilege::USER } else { mpp };
            self.mstatus &= !mstatus::MPP;
            if self.priv_mode != privilege::MACHINE { self.mstatus &= !mstatus::MPRV; }
        }
        self.pc = self.mepc;
    }
}

/// `scause` in the S31's CLIC mode (Linux arch/riscv/include/asm/csr.h, integration/v6.18-esp32s31):
/// the interrupt bit, SPP (28) and SPIE (27) aliasing sstatus's, SPIL (23:16), the cause (11:0).
pub mod scause {
    pub const SPP: u32 = 1 << 28; pub const SPIE: u32 = 1 << 27;
    pub const SPIL_SHIFT: u32 = 16; pub const SPIL: u32 = 0xff << 16;
}

impl Cpu {
    /// CSRs the S31 does not have: an access is an illegal instruction, which OpenSBI's
    /// feature probing depends on (lib/sbi/sbi_hart.c `hart_detect_features`, OpenSBI
    /// integration/v1.6-esp32s31 @ 5395e03, the pin in sbc-emu's esp32s31 docs). menvcfg absent
    /// makes it a privileged-ISA v1.11 hart; no HPM counters, Sscofpmf, AIA, Sstc, Smstateen,
    /// Smcntrpmf, mstatush, H; 16 PMP entries.
    fn csr_absent(n: u32) -> bool {
        matches!(n, 0x10a | 0x10c | 0x14d | 0x15d | 0x30a | 0x31a | 0x30c..=0x30f | 0x31c..=0x31f | 0x310
            | 0x321 | 0x322 | 0x721 | 0x722 | 0x323..=0x33f | 0x3a4..=0x3af | 0x3c0..=0x3ef
            | 0xb03..=0xb1f | 0xb83..=0xb9f | 0xc03..=0xc1f | 0xc83..=0xc9f | 0xda0 | 0xfb0
            | 0x200..=0x2ff | 0x600..=0x6ff | 0xa00..=0xaff | 0xe00..=0xeff)
    }

    /// Whether this CSR access is an illegal instruction at the current privilege (only with
    /// `privileged`; the M-only profiles accept every CSR as before). The privilege check is
    /// the privileged ISA's CSR rules (bits 9:8 hold the minimum privilege; a read-only CSR,
    /// bits 11:10 = 3, rejects writes); TVM/TSR-style gates are `satp`/`sret`/`sfence.vma`
    /// in `exec`, counter gating is mcounteren/scounteren (privileged ISA, "Counters").
    pub fn csr_illegal(&self, n: u32, write: bool) -> bool {
        use csr::*;
        if !self.privileged { return false; }
        if (n >> 8) & 3 > self.priv_mode { return true; }
        if write && n >> 10 == 3 { return true; }
        let s = self.priv_mode == privilege::SUPERVISOR;
        match n {
            SATP => s && self.mstatus & mstatus::TVM != 0,
            // sie/sip are inactive in CLIC mode; S-mode accesses trap and OpenSBI emulates them
            // (lib/sbi/sbi_emulate_csr.c, CONFIG_SMCLIC)
            SIE | SIP => s,
            CYCLE | TIME | INSTRET | CYCLEH | TIMEH | INSTRETH => {
                let bit = 1 << (n & 0x1f);
                (self.priv_mode < privilege::MACHINE && self.mcounteren & bit == 0)
                    || (self.priv_mode == privilege::USER && self.scounteren & bit == 0)
            }
            _ => Self::csr_absent(n),
        }
    }

    fn read_priv_csr(&mut self, n: u32) -> Option<u32> {
        use csr::*;
        let cycles = self.cycle_count.wrapping_sub(self.cycle_base);
        Some(match n {
            SSTATUS => self.mstatus & mstatus::SSTATUS_READ,
            SIE | SIP => 0,
            STVEC => (self.stvec & !0x3f) | 3,
            SCOUNTEREN => self.scounteren,
            SSCRATCH => self.sscratch,
            SEPC => self.sepc,
            SCAUSE => self.scause | if self.mstatus & mstatus::SPP != 0 { scause::SPP } else { 0 } | if self.mstatus & mstatus::SPIE != 0 { scause::SPIE } else { 0 },
            STVAL => self.stval,
            SATP => self.satp,
            MEDELEG => self.medeleg,
            MIDELEG => self.mideleg,
            MCOUNTEREN => self.mcounteren,
            MIP => self.mip,
            // the S31's mtime: the CPU clock (timebase-frequency 320 MHz in its device trees)
            TIME | CYCLE => cycles as u32,
            TIMEH | CYCLEH => (cycles >> 32) as u32,
            _ => return None,
        })
    }

    fn write_priv_csr(&mut self, n: u32, v: u32) -> bool {
        use csr::*;
        match n {
            SSTATUS => {
                let m = mstatus::SSTATUS_WRITE;
                let w = (self.mstatus & !m) | (v & m);
                self.write_mstatus_priv(w);
            }
            MSTATUS => self.write_mstatus_priv(v),
            SIE | SIP => {}
            STVEC => self.stvec = v & !0x3f,
            SCOUNTEREN => self.scounteren = v,
            SSCRATCH => self.sscratch = v,
            SEPC => self.sepc = v & !1,
            SCAUSE => {
                self.scause = v & (mcause::INTERRUPT | scause::SPIL | mcause::CODE);
                self.mstatus = (self.mstatus & !(mstatus::SPP | mstatus::SPIE))
                    | if v & scause::SPP != 0 { mstatus::SPP } else { 0 } | if v & scause::SPIE != 0 { mstatus::SPIE } else { 0 };
            }
            STVAL => self.stval = v,
            // no ASID bits (ASIDLEN = 0, satp32 layout per ESP-IDF v5.5.4 encoding.h:158-167):
            // MODE Sv32 or Bare plus the 22-bit PPN; Linux then flushes on every switch
            SATP => { self.satp = v & 0x803f_ffff; self.tlb.flush(); }
            // delegatable exceptions on this hart (privileged ISA, "medeleg"): instruction
            // misaligned/access/page faults, illegal instruction, breakpoint, load/store
            // misaligned/access/page faults — not the ecall-from-S/M bits (10, 11)
            MEDELEG => self.medeleg = v & 0x0004_b3ff & !(1 << 11) & !(1 << 10),
            // SSIP | STIP | SEIP (privileged ISA, "mideleg")
            MIDELEG => self.mideleg = v & 0x222,
            MCOUNTEREN => self.mcounteren = v & 7,
            MIP => self.mip = (self.mip & !0x222) | (v & 0x222),
            TIME | TIMEH => {}
            _ => return false,
        }
        true
    }

    /// mstatus as the S31 keeps it: FS/XS/SD as before, MPP WARL (the reserved 2 reads as U).
    fn write_mstatus_priv(&mut self, v: u32) {
        let mut v = v;
        if v & mstatus::MPP == 2 << 11 { v &= !mstatus::MPP; }
        let sd = if v & mstatus::FS == mstatus::FS_DIRTY { mstatus::SD } else { 0 };
        self.mstatus = (v & !mstatus::SD) | sd;
        if self.has_pie() || self.has_hwlp() { self.update_xs(); }
    }

    /// A trap on a core with S and U: delegated to S per medeleg/mideleg (or, for a CLIC
    /// interrupt, per its mode, `s_irq`), otherwise taken in M as on every profile.
    /// Delegation never applies from M itself (privileged ISA, "Trap Delegation").
    pub fn trap_priv(&mut self, cause: u32, tval: u32, epc: u32, s_irq: Option<bool>) {
        let irq = cause & mcause::INTERRUPT != 0;
        let code = cause & mcause::CODE;
        let to_s = s_irq.unwrap_or_else(|| {
            self.priv_mode <= privilege::SUPERVISOR && code < 32
                && ((if irq { self.mideleg } else { self.medeleg }) >> code) & 1 != 0
        });
        if to_s {
            self.reservation = None;
            self.sepc = epc;
            self.stval = tval;
            self.scause = (cause & (mcause::INTERRUPT | mcause::CODE)) | (self.sil << scause::SPIL_SHIFT);
            let spie = if self.mstatus & mstatus::SIE != 0 { mstatus::SPIE } else { 0 };
            let spp = if self.priv_mode == privilege::SUPERVISOR { mstatus::SPP } else { 0 };
            self.mstatus = (self.mstatus & !(mstatus::SIE | mstatus::SPIE | mstatus::SPP)) | spie | spp;
            self.priv_mode = privilege::SUPERVISOR;
            self.pc = self.stvec & !0x3f;
            self.waiting = false;
        } else {
            let prev = self.priv_mode;
            self.trap_m(cause, tval, epc);
            self.mstatus = (self.mstatus & !mstatus::MPP) | (prev << 11);
            self.priv_mode = privilege::MACHINE;
        }
    }

    /// `sret` (with the S31's CLIC: an interrupt-type scause reloads the level from SPIL).
    pub fn sret(&mut self) {
        let spp = self.mstatus & mstatus::SPP != 0;
        if self.scause & mcause::INTERRUPT != 0 { self.sil = (self.scause & scause::SPIL) >> scause::SPIL_SHIFT; }
        let sie = if self.mstatus & mstatus::SPIE != 0 { mstatus::SIE } else { 0 };
        self.mstatus = (self.mstatus & !(mstatus::SIE | mstatus::SPP | mstatus::MPRV)) | sie | mstatus::SPIE;
        self.priv_mode = if spp { privilege::SUPERVISOR } else { privilege::USER };
        self.pc = self.sepc;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn privileged_mret_and_sret_round_trip() {
        let mut c = Cpu::new_esp32s31();
        assert!(c.privileged && c.misa & MISA_S != 0 && c.misa & MISA_U != 0);
        c.write_csr(csr::STVEC, 0x3000);
        // M -> S by mret: privilege follows MPP, MPP clears, MPIE sets
        c.write_csr(csr::MEPC, 0x1000);
        c.mstatus = (c.mstatus & !mstatus::MPP) | (privilege::SUPERVISOR << 11);
        c.mret();
        assert_eq!((c.priv_mode, c.pc), (privilege::SUPERVISOR, 0x1000));
        assert_eq!(c.mstatus & mstatus::MPP, 0);
        assert_ne!(c.mstatus & mstatus::MPIE, 0);
        // a delegated load page fault taken in S: sepc/stval/scause set, SPP records S
        c.mstatus |= mstatus::SIE;
        c.write_csr(csr::MEDELEG, 1 << exc::LOAD_PAGE_FAULT);
        c.trap(exc::LOAD_PAGE_FAULT, 0xdead_0000, 0x2000);
        assert_eq!((c.priv_mode, c.pc), (privilege::SUPERVISOR, 0x3000));
        assert_eq!((c.sepc, c.stval), (0x2000, 0xdead_0000));
        assert_eq!(c.scause & mcause::CODE, exc::LOAD_PAGE_FAULT);
        assert_ne!(c.mstatus & mstatus::SPP, 0);
        assert_ne!(c.mstatus & mstatus::SPIE, 0); // SIE was set
        assert_eq!(c.mstatus & mstatus::SIE, 0);
        // sret back to the faulting S instruction (SPP still S)
        c.sret();
        assert_eq!((c.priv_mode, c.pc), (privilege::SUPERVISOR, 0x2000));
        assert_ne!(c.mstatus & mstatus::SIE, 0);
        // and sret to U when SPP clears
        c.write_csr(csr::SEPC, 0x4000);
        c.mstatus &= !mstatus::SPP;
        c.sret();
        assert_eq!((c.priv_mode, c.pc), (privilege::USER, 0x4000));
    }

    #[test]
    fn delegation_routes_only_delegated_causes_from_below_m() {
        let mut c = Cpu::new_esp32s31();
        c.write_csr(csr::MTVEC, 0x8000);
        c.write_csr(csr::STVEC, 0x9000);
        c.write_csr(csr::MEDELEG, 1 << exc::LOAD_PAGE_FAULT);
        c.write_csr(csr::MIDELEG, 1 << 9); // SEIP
        c.priv_mode = privilege::SUPERVISOR;
        c.trap(exc::LOAD_PAGE_FAULT, 0x1000, 0x2000);
        assert_eq!((c.priv_mode, c.pc), (privilege::SUPERVISOR, 0x9000));
        // not delegated: taken in M, MPP records the previous privilege
        c.priv_mode = privilege::SUPERVISOR;
        c.trap(exc::LOAD_ACCESS_FAULT, 0x1000, 0x2000);
        assert_eq!((c.priv_mode, c.pc), (privilege::MACHINE, 0x8000));
        assert_eq!((c.mepc, c.mtval), (0x2000, 0x1000));
        assert_eq!((c.mstatus & mstatus::MPP) >> 11, privilege::SUPERVISOR);
        // delegation never applies from M itself
        c.trap(exc::LOAD_PAGE_FAULT, 0x1000, 0x2000);
        assert_eq!((c.priv_mode, c.pc), (privilege::MACHINE, 0x8000));
        // a delegated interrupt from U goes to S with the interrupt bit in scause
        c.priv_mode = privilege::USER;
        c.trap(0x8000_0000 | 9, 0, 0x2100);
        assert_eq!((c.priv_mode, c.pc), (privilege::SUPERVISOR, 0x9000));
        assert_eq!(c.scause & (mcause::INTERRUPT | mcause::CODE), 0x8000_0000 | 9);
    }

    #[test]
    fn profile_off_is_the_m_only_core() {
        let mut c = Cpu::new_rv32imac();
        assert!(!c.privileged && c.misa & MISA_S == 0 && c.misa & MISA_U == 0);
        // S CSRs are plain csr_other storage, exactly as before the profile existed
        c.write_csr(csr::SATP, 0x8000_1234);
        assert_eq!(c.read_csr(csr::SATP), 0x8000_1234);
        assert!(!c.csr_illegal(csr::SATP, true));
        // traps always go to M and privilege never leaves it
        c.write_csr(csr::MTVEC, 0x8000);
        c.write_csr(csr::MEDELEG, u32::MAX);
        c.trap(exc::LOAD_PAGE_FAULT, 0x1000, 0x2000);
        assert_eq!((c.priv_mode, c.pc, c.sepc), (privilege::MACHINE, 0x8000, 0));
        c.mret();
        assert_eq!((c.priv_mode, c.pc), (privilege::MACHINE, 0x2000));
    }

    #[test]
    fn csr_legality_follows_privilege_and_absence() {
        let mut c = Cpu::new_esp32s31();
        c.priv_mode = privilege::SUPERVISOR;
        assert!(c.csr_illegal(csr::MSTATUS, false));
        assert!(!c.csr_illegal(csr::SSTATUS, true));
        assert!(!c.csr_illegal(csr::SATP, true));
        c.mstatus |= mstatus::TVM;
        assert!(c.csr_illegal(csr::SATP, true)); // TVM gates satp in S
        c.mstatus &= !mstatus::TVM;
        assert!(c.csr_illegal(csr::SIE, false)); // sie inactive in CLIC mode (OpenSBI emulates)
        c.priv_mode = privilege::MACHINE;
        assert!(c.csr_illegal(0x30a, true)); // menvcfg: absent on the S31
        assert!(c.csr_illegal(0xb03, false)); // mhpmevent3: absent
        assert!(!c.csr_illegal(0x3b0, true)); // pmpaddr0 exists (16 PMP entries)
        c.priv_mode = privilege::USER;
        assert!(c.csr_illegal(csr::SSTATUS, false));
        assert!(c.csr_illegal(csr::TIME, false)); // mcounteren = 0
        c.write_csr(csr::MCOUNTEREN, 7);
        c.write_csr(csr::SCOUNTEREN, 7);
        assert!(!c.csr_illegal(csr::TIME, false));
    }
}
