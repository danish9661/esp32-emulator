//! GPIO matrix: output/enable/input words, per-pin config and interrupt types, the function
//! selection tables, and the edge queues the SoC hands to its board and pulse counters.
use crate::device::{Device, WriteEffect};
use crate::regram::RegRam;

// ------------------------------------------------------------------ GPIO
/// Pins the arrays have room for: the P4's 57. `Gpio::pins` is how many a chip has (S3 49).
pub const GPIO_MAX_PINS: usize = 57;

/// Which register map this GPIO sits at: the low word-0 offsets of the ENABLE / IN /
/// STATUS / PROCPU_INT / PINn blocks, plus (for `C5`/`H21`) the matrix-table placement
/// below. `C6` is the canonical map every other current adapter shares (S3/C3/C6/P4: ENABLE
/// +0x20, IN +0x3c, STATUS +0x44, PROCPU_INT +0x5c, PIN0 +0x74 — e.g. IDF v5.5.4
/// soc/esp32c6/register/soc/gpio_reg.h:113,197,221,293,365; FUNC0_IN_SEL_CFG +0x154,
/// FUNC0_OUT_SEL_CFG +0x554). `C5` is the ESP32-C5 map (ENABLE +0x34, IN +0x64, STATUS
/// +0x74, PROCPU_INT +0xa4, PIN0 +0xd4 — soc/esp32c5/register/soc/gpio_reg.h:137,235,266,
/// 380,496; FUNC0_IN_SEL_CFG +0x2d4 :2787 through FUNC116 +0x4a4 :6102, FUNC0_OUT_SEL_CFG
/// +0xad4 :6141 through FUNC28 +0xb44 :7569): `translate` folds those offsets onto the
/// canonical ranges so the rest of the model is layout-free. OUT/OUT1 keep the canonical
/// offsets on both maps (+0x4..+0x18). Named residuals on the C5/H21 map: STRAP (+0x0,
/// gpio_reg.h:17 — the canonical +0x38 is ENABLE_W1TS there) and DATE (+0xdfc :7634,
/// default 37815040) stay on the canonical words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GpioLayout {
    /// ENABLE word 0 (W1TS/W1TC at +4/+8, word 1 block at +0xc..+0x14 on both maps).
    pub enable: u32,
    /// IN word 0 (word 1 at +4).
    pub input: u32,
    /// STATUS word 0 (W1TS/W1TC at +4/+8, word 1 block at +0xc..+0x14).
    pub status: u32,
    /// PROCPU_INT word 0 (PROCPU_INT1 at +0xc canonical / +8 C5 — see `translate`).
    pub procpu_int: u32,
    /// PIN0_CFG word (PINn at +4n).
    pub pin0: u32,
    /// `GPIO_SIGn_IN_SEL` bit: 7 on the canonical map and on H21, 8 on the C5.
    pub input_select: u32,
    /// GPIO_EXT ETM bindings sit on the C5-family map (EVENT_CHn at GPIO +0xf18 with
    /// 6-bit pin sel, TASK_Pn at GPIO +0xf58, five pins per word in 6-bit fields:
    /// sel [2:0] at 6*k, enable at 6*k+5 — IDF v5.5.4 esp32c61 gpio_ext_reg.h:57/209,
    /// hal/esp32c61/include/hal/gpio_etm_ll.h `gpio_ll_etm_gpio_set_task_channel`)
    /// instead of the canonical C6 map (EVENT +0xf60 with 5-bit sel;
    /// TASK +0xfa0, byte per pin). Set only for the C61 here; the canonical decode
    /// stays the behaviour of every other layout (the C5 header shares the map —
    /// flipping it is that chip lane's call, not this one's).
    pub etm_ext: bool,
}
impl GpioLayout {
    pub const C6: Self = Self { enable: 0x20, input: 0x3c, status: 0x44, procpu_int: 0x5c, pin0: 0x74, input_select: 0x80, etm_ext: false };
    pub const C5: Self = Self { enable: 0x34, input: 0x64, status: 0x74, procpu_int: 0xa4, pin0: 0xd4, input_select: 0x100, etm_ext: false };
    /// ESP32-C61 (IDF v5.5.4): the same numeric map as the C5, independently sourced —
    /// ENABLE +0x34 (gpio_reg.h:101), IN +0x64 (:173), STATUS +0x74 (:197), PROCPU_INT
    /// +0xa4 (:269), PIN0 +0xd4 (:341). SIGn_IN_SEL is bit 8 (gpio_reg.h:2094), as on C5.
    pub const C61: Self = Self { enable: 0x34, input: 0x64, status: 0x74, procpu_int: 0xa4, pin0: 0xd4, input_select: 0x100, etm_ext: true };
    /// ESP32-H21 (IDF v5.5.4): the C5 register offsets (ENABLE +0x34, IN +0x64, STATUS
    /// +0x74, PROCPU_INT +0xa4, PIN0 +0xd4, FUNC0_IN_SEL_CFG +0x2d4, FUNC0_OUT_SEL_CFG
    /// +0xad4 — soc/esp32h21/register/soc/gpio_reg.h:65,101,113,149,185,1715,4172) but
    /// `GPIO_SIGn_IN_SEL` is bit 7 (:1734), not the C5's bit 8, so `translate` (which keys
    /// on the fields, not on identity with `C5`) folds H21 exactly like C5.
    pub const H21: Self = Self { enable: 0x34, input: 0x64, status: 0x74, procpu_int: 0xa4, pin0: 0xd4, input_select: 0x80, etm_ext: false };
    /// ESP32-H4 (IDF v5.5.4 soc/esp32h4/register/soc/gpio_reg.h): the C5 map verbatim —
    /// ENABLE +0x34 (:137), IN +0x64 (:235), STATUS +0x74 (:266), PROCPU_INT +0xa4 (:380),
    /// PIN0 +0xd4 (:496), FUNC0_IN_SEL_CFG +0x2d4 (:3656) through FUNC116 +0x4a4 (:6971),
    /// STRAP +0x0 (:17) — with the OUT table extended by the pin count: FUNC0_OUT_SEL_CFG
    /// +0xad4 through FUNC39 +0xb70 (:10013) for its 40 pins (`translate` derives the OUT
    /// range end from `pins`, identical for the C5's 29).
    pub const H4: Self = Self { enable: 0x34, input: 0x64, status: 0x74, procpu_int: 0xa4, pin0: 0xd4, input_select: 0x100, etm_ext: false };
}

pub struct Gpio {
    pub out: u64, pub enable: u64, pub input: u64, pub status: u64, pub pin: [u32; GPIO_MAX_PINS],
    pub func_in_sel: [u32; 256], pub func_out_sel: [u32; GPIO_MAX_PINS], ram: RegRam,
    /// the chip's pin count: 49 unless `with_pins` says otherwise. The register map is the S3's,
    /// whose PIN registers stop at pin 48 (0x134); a chip with more reaches the rest through
    /// `set_pin_config`.
    pub pins: u8,
    pub input_changes: Vec<(u8, bool)>,
    /// (pin, level) changes of enabled outputs since last drain
    pub changes: Vec<(u8, bool)>,
    pub strap: u32,
    pull_up: u64, pull_down: u64,
    external_mask: u64, external_levels: u64,
    pub int_ena_pins: u64,
    matrix_input_pins: u64,
    /// GPIO matrix input-select bit: 6 on C3, 7 on S3/C6.
    pub input_select: u32,
    /// Register-map variant (see `GpioLayout`): `C6` unless `with_layout` says otherwise.
    pub layout: GpioLayout,
    /// This chip has the GPIO ETM extension (C6, P4, C61): the GPIO_EXT event/task binding
    /// registers are live at the layout's offsets (canonical +0xf60/+0xfa0, or the
    /// `etm_ext` C61 offsets +0xf18/+0xf58; elsewhere register RAM, as before).
    pub etm: bool,
    /// GPIO_EXT_ETM_EVENT_CHn_CFG: pin sel in bits 4:0 (canonical) or 5:0 (`etm_ext`),
    /// bit 7 = channel enable (gpio_ext_reg.h).
    pub etm_event_cfg: [u32; 8],
    /// GPIO_EXT_ETM_TASK_Pn_CFG: canonical per-pin byte = enable bit 0, task channel
    /// bits 3:1 (14 words cover the P4's 57 pins; the C6's struct has 8); `etm_ext`
    /// packs five pins per word in 6-bit fields (sel [2:0] at 6*k, enable at 6*k+5).
    pub etm_task_cfg: [u32; 14],
}
impl Gpio {
    pub fn new() -> Self { Self::with_pins(49) }
    /// A GPIO with `pins` pins, at most `GPIO_MAX_PINS` (the P4's 57).
    pub fn with_pins(pins: u8) -> Self {
        assert!(pins as usize <= GPIO_MAX_PINS, "{pins} GPIO pins, at most {GPIO_MAX_PINS}");
        Gpio { out: 0, enable: 0, input: (1u64 << pins) - 1, status: 0, pin: [0; GPIO_MAX_PINS], func_in_sel: [0x3c; 256], func_out_sel: [0x100; GPIO_MAX_PINS], ram: RegRam::new(), pins, changes: Vec::new(), strap: 0x0f, input_changes: Vec::new(), pull_up: 0, pull_down: 0, external_mask: 0, external_levels: 0, int_ena_pins: 0, matrix_input_pins: 0, input_select: 0x80, layout: GpioLayout::C6, etm: false, etm_event_cfg: [0; 8], etm_task_cfg: [0; 14] } }
    /// A GPIO on another chip's matrix map (see `GpioLayout`): `with_pins` plus the layout's
    /// matrix input-select bit (C5 `GPIO_SIGn_IN_SEL` is bit 8, gpio_reg.h:2818; H21's is
    /// bit 7, esp32h21 gpio_reg.h:1734 — carried on the layout). The `func_out_sel` reset
    /// fill stays `with_pins`' 0x100 here: that is the C5/H21 header default 256
    /// (esp32c5 gpio_reg.h:6142; esp32h21 gpio_reg.h:4173) and the S3/P4 one; the C3/C6
    /// adapters keep overriding it with their own 128 fill as before.
    pub fn with_layout(pins: u8, layout: GpioLayout) -> Self {
        let mut g = Self::with_pins(pins);
        g.layout = layout;
        g.input_select = layout.input_select;
        g
    }
    /// Fold this layout's offsets onto the canonical ranges the matches below use (C6
    /// layout: identity). C5/H21 matrix tables: FUNCn_IN_SEL_CFG +0x2d4..=0x4a4 (signals
    /// 0..=116) and FUNCn_OUT_SEL_CFG +0xad4..=0xb44 (pins 0..=28) — gpio_reg.h:2787,6102,
    /// 6141,7569 (IDF v5.5.4 soc/esp32c5/register/soc/; esp32h21 gpio_reg.h:1715,3929,4172,5144
    /// — the same offsets, pins only to 25). C5/H21 low blocks fold by their
    /// `GpioLayout` fields: ENABLE +0x34..+0x48 (six words incl. ENABLE1 at +0x40,
    /// :137-218), IN +0x64/+0x68 (:235), STATUS +0x74..+0x88 (six words incl. STATUS1 at
    /// +0x80, :266-362), PROCPU_INT +0xa4 and PROCPU_INT1 +0xac (:380,420), PINn
    /// +0xd4..+4*pins (:496,2708). Real C5/H21 registers win overlaps with canonical offsets
    /// (e.g. +0x34 is canonical ENABLE1_W1TC but C5/H21 ENABLE). Canonical-only offsets that
    /// are reserved gaps on the C5/H21 map (no registers there in gpio_reg.h) park in register
    /// RAM (+0xe00+off low words, +0x800/+0xc00 matrix words) instead of driving the model.
    fn translate(&self, off: u32) -> u32 {
        if self.layout != GpioLayout::C5 && self.layout != GpioLayout::C61 && self.layout != GpioLayout::H21 && self.layout != GpioLayout::H4 { return off; }
        let l = self.layout;
        match off {
            0x2d4..=0x4a4 => off - 0x180,
            x if (0xad4..0xad4 + 4 * self.pins as u32).contains(&x) => x - 0x580,
            x if (l.enable..l.enable + 0x18).contains(&x) => x - l.enable + 0x20,
            x if (l.input..l.input + 8).contains(&x) => x - l.input + 0x3c,
            x if (l.status..l.status + 0x18).contains(&x) => x - l.status + 0x44,
            x if x == l.procpu_int => 0x5c,
            x if x == l.procpu_int + 8 => 0x68,
            x if (l.pin0..l.pin0 + 4 * self.pins as u32).contains(&x) => x - l.pin0 + 0x74,
            0x20..=0x30 | 0x4c..=0x63 | 0x8c..=0xd3 => 0xe00 + off,
            0x154..=0x550 => off - 0x154 + 0x800,
            0x554..=0x614 => off - 0x554 + 0xc00,
            _ => off,
        }
    }
    /// The bits of this GPIO's pins.
    fn mask(&self) -> u64 { (1u64 << self.pins) - 1 }
    /// A PIN register by pin number (INT_TYPE 9:7, INT_ENA 17:13), for pins past the S3 map.
    pub fn set_pin_config(&mut self, pin: usize, v: u32) {
        if pin >= self.pins as usize { return; }
        self.pin[pin] = v;
        let enabled = v & (1 << 13) != 0 && matches!((v >> 7) & 7, 1..=5);
        self.int_ena_pins = (self.int_ena_pins & !(1 << pin)) | (u64::from(enabled) << pin);
    }
    /// Report every pin whose driven level changed: `out & enable` before against after. Both
    /// words matter — a driver that toggles the output *enable* to produce a level (IDF 5.5's
    /// esp_lcd releases the D/C line after each colour transfer and re-enables it before the
    /// next) changes what a board sees just as much as one that toggles `out`.
    fn note_out(&mut self, old_out: u64, old_enable: u64) {
        let vis = self.out & self.enable; let oldvis = old_out & old_enable;
        let mut diff = (vis ^ oldvis) & self.mask();
        while diff != 0 {
            let p = diff.trailing_zeros() as u8;
            self.changes.push((p, vis & (1u64 << p) != 0));
            diff &= diff - 1;
        }
    }
    /// Drive an input; returns whether its resolved level changed.
    pub fn set_input(&mut self, pin: u8, level: bool) -> bool {
        if pin >= self.pins { return false; }
        let mask = 1u64 << pin;
        self.external_mask |= mask;
        if level { self.external_levels |= mask; } else { self.external_levels &= !mask; }
        self.resolve(mask, u64::MAX)
    }
    /// Stop driving a pin externally; return whether output/pull resolution changed its level.
    pub fn release_input(&mut self, pin: u8) -> bool {
        if pin >= self.pins { return false; }
        let mask = 1u64 << pin;
        self.external_mask &= !mask;
        self.resolve(mask, u64::MAX)
    }
    /// IDF v5.5.4 components/soc/esp32{c3,c6,s3}/register/soc/io_mux_reg.h:42-50.
    pub fn set_pad(&mut self, pin: u8, v: u32) {
        self.set_pulls(pin, v & (1 << 8) != 0, v & (1 << 7) != 0);
    }
    pub fn set_pulls(&mut self, pin: u8, up: bool, down: bool) {
        if pin >= self.pins { return; }
        let mask = 1u64 << pin;
        self.pull_up = (self.pull_up & !mask) | if up { mask } else { 0 };
        self.pull_down = (self.pull_down & !mask) | if down { mask } else { 0 };
        self.resolve(mask, u64::MAX);
    }
    /// Preserve host drives across a chip reset, without retaining pad configuration or edges.
    pub fn restore_external(&mut self, old: &Self) {
        self.external_mask = old.external_mask;
        self.external_levels = old.external_levels;
        self.resolve(self.external_mask, u64::MAX);
        self.input_changes.clear();
    }
    // INT_TYPE/INT_ENA: IDF v5.5.4 components/soc/esp32s3/register/soc/gpio_reg.h:278-301.
    // C3/C6 use the same fields; see docs/evidence/gpio-input-feedback/README.md.
    fn resolve(&mut self, mask: u64, record: u64) -> bool {
        let mask = mask & self.mask();
        // Host-driven levels are ideal digital sources; opposing output drivers do not
        // model electrical contention. Floating and simultaneous pulls retain HIGH.
        let passive = self.pull_up | !self.pull_down;
        let driven = (self.out & self.enable) | (passive & !self.enable);
        let levels = (self.external_levels & self.external_mask) | (driven & !self.external_mask);
        let mut changed = (self.input ^ levels) & mask;
        self.input = (self.input & !mask) | (levels & mask);
        let input_changed = changed != 0;
        while changed != 0 {
            let pin = changed.trailing_zeros() as u8;
            let bit = 1u64 << pin;
            let level = self.input & bit != 0;
            if record & bit != 0 { self.input_changes.push((pin, level)); }
            let typ = (self.pin[pin as usize] >> 7) & 7;
            if (level && typ == 1) || (!level && typ == 2) || typ == 3 {
                self.status |= bit;
            }
            changed &= changed - 1;
        }
        input_changed
    }
    pub fn level(&self, pin: u8) -> bool {
        if pin >= self.pins { return false; }
        self.input & (1u64 << pin) != 0
    }
    /// Event-channel pin-select mask: 5 bits canonical, 6 bits on the `etm_ext` map
    /// (gpio_ext_reg.h CH0_EVENT_SEL [5:0] on the C61 vs [4:0] on the C6).
    fn etm_sel_mask(&self) -> u32 { if self.layout.etm_ext { 0x3f } else { 0x1f } }
    /// Pins an enabled GPIO ETM event channel watches (their edges join `input_changes`).
    fn etm_event_pins(&self) -> u64 {
        if !self.etm { return 0; }
        let mask = self.etm_sel_mask();
        self.etm_event_cfg.iter().fold(0, |m, &cfg| {
            let pin = cfg & mask;
            if cfg & 0x80 != 0 && pin < self.pins as u32 { m | (1u64 << pin) } else { m }
        })
    }
    /// ETM event ids a pin edge fires, per enabled binding: rise 1+ch, fall 9+ch, any 17+ch
    /// (soc_etm_source.h). At most two per channel.
    pub fn etm_event_ids(&self, pin: u8, level: bool) -> ([u8; 16], usize) {
        let mut out = [0u8; 16];
        let mut n = 0usize;
        if !self.etm { return (out, 0); }
        let mask = self.etm_sel_mask();
        for (ch, &cfg) in self.etm_event_cfg.iter().enumerate() {
            if cfg & 0x80 == 0 || cfg & mask != pin as u32 { continue; }
            out[n] = if level { 1 + ch as u8 } else { 9 + ch as u8 };
            n += 1;
            out[n] = 17 + ch as u8;
            n += 1;
        }
        (out, n)
    }
    /// ETM GPIO task on channel `chan` (0 set, 1 clear, 2 toggle): drives every pin whose
    /// task binding selects this channel, through `out` (visibility follows `enable`, as a
    /// CPU write does). Returns whether any pin was bound.
    pub fn etm_gpio_task(&mut self, chan: u8, action: u8) -> bool {
        if !self.etm || chan >= 8 { return false; }
        let (old, old_enable) = (self.out, self.enable);
        let mut bound = false;
        for pin in 0..self.pins as usize {
            // The binding struct has 14 words: canonical pins 0..55 at four pins per word
            // (gpio_ext_struct.h; pin 56 on the P4 has no ETM task register); `etm_ext`
            // packs five pins per word (no C61 pin reaches the array end either way).
            let (en, sel) = if self.layout.etm_ext {
                if pin / 5 >= self.etm_task_cfg.len() { continue; }
                let field = self.etm_task_cfg[pin / 5] >> ((pin % 5) * 6);
                (field & 0x20 != 0, field & 7)
            } else {
                if pin / 4 >= self.etm_task_cfg.len() { continue; }
                let byte = self.etm_task_cfg[pin / 4] >> ((pin % 4) * 8) & 0xff;
                (byte & 1 != 0, (byte >> 1) & 7)
            };
            if !en || sel != chan as u32 { continue; }
            bound = true;
            let bit = 1u64 << pin;
            match action { 0 => self.out |= bit, 1 => self.out &= !bit, _ => self.out ^= bit }
        }
        if bound {
            self.note_out(old, old_enable);
            self.resolve(old ^ self.out, self.matrix_input_pins | self.etm_event_pins());
        }
        bound
    }
    /// `GPIO_STATUS_REG` (0x44) / `GPIO_PCPU_INT_REG` (0x5c, `soc/gpio_reg.h`, IDF v5.5.3): the
    /// latched edge bits, plus every level-type pin (`INT_TYPE` 4: low, 5: high) whose condition
    /// holds right now. A level interrupt's status stays set for as long as the level does, and
    /// `gpio_intr_service` (`esp_driver_gpio/src/gpio.c`) reads `PCPU_INT` through
    /// `gpio_ll_get_intr_status` to find the pins whose handlers to call: without them here it
    /// found none. Masking of `PCPU_INT` by `INT_ENA` is not modelled, as before.
    fn status_now(&self) -> u64 {
        (0..self.pins).filter(|&p| { let typ = (self.pin[p as usize] >> 7) & 7; (typ == 4 && !self.level(p)) || (typ == 5 && self.level(p)) }).fold(self.status, |m, p| m | (1u64 << p))
    }
    pub fn irq(&self) -> bool {
        // Level-type interrupts on current input, plus latched edge status, gated by INT_ENA
        // (bits 13..17, bit 13 = core0). Only pins in `int_ena_pins` (INT_ENA set with a live
        // type 1..=5, maintained by `set_pin_config`) can assert through the level/status
        // terms, so the idle scan is a mask test instead of a per-pin loop over every pin.
        let mut m = self.int_ena_pins;
        while m != 0 {
            let p = m.trailing_zeros() as u8;
            m &= m - 1;
            let typ = (self.pin[p as usize] >> 7) & 7;
            if self.status & (1u64 << p) != 0 || (typ == 4 && !self.level(p)) || (typ == 5 && self.level(p)) { return true; }
        }
        // A latched status bit can outlive its pin's type (reconfigured to type 0 with INT_ENA
        // still set, or set directly through STATUS_W1TS): the ungated scan asserts for any
        // enabled pin carrying a status bit, so cover status bits outside `int_ena_pins` too.
        let mut s = self.status & !self.int_ena_pins;
        while s != 0 {
            let p = s.trailing_zeros() as u8;
            s &= s - 1;
            if p < self.pins && self.pin[p as usize] & (1 << 13) != 0 { return true; }
        }
        false
    }
    pub fn read(&mut self, off: u32) -> u32 {
        let off = self.translate(off);
        match off {
            0x4 => self.out as u32, 0x10 => (self.out >> 32) as u32,
            0x20 => self.enable as u32, 0x2c => (self.enable >> 32) as u32,
            0x38 => self.strap,
            0x3c => self.input as u32, 0x40 => (self.input >> 32) as u32,
            0x44 | 0x5c => self.status_now() as u32, 0x50 | 0x68 => (self.status_now() >> 32) as u32,   // STATUS, and PCPU_INT: the status seen by core 0
            0x74..=0x134 => self.pin[((off - 0x74) / 4) as usize],
            0x154..=0x550 => self.func_in_sel[((off - 0x154) / 4) as usize],
            0x554..=0x614 => self.func_out_sel[((off - 0x554) / 4) as usize],
            // `etm_ext` (C61) GPIO_EXT bindings: EVENT_CH0 at GPIO_EXT +0x118 and
            // TASK_P0 at +0x158 (gpio_ext_reg.h:57/209; EXT base = GPIO +0xe00), six
            // task words for 30 pins. These arms precede (and guard off) the canonical
            // ranges they overlap (+0xf60 is TASK_P2 on this map).
            0xf18..=0xf34 if self.etm && self.layout.etm_ext => self.etm_event_cfg[((off - 0xf18) / 4) as usize],
            0xf58..=0xf6c if self.etm && self.layout.etm_ext => self.etm_task_cfg[((off - 0xf58) / 4) as usize],
            0xf60..=0xf7c if self.etm && !self.layout.etm_ext => self.etm_event_cfg[((off - 0xf60) / 4) as usize],
            0xfa0..=0xfd4 if self.etm && !self.layout.etm_ext => self.etm_task_cfg[((off - 0xfa0) / 4) as usize],
            0x6fc => 0x2006130,
            _ => self.ram.read(off),
        }
    }
    // Keep the Device wrapper specialized to its bounded register offset even
    // when another chip adapter also calls this shared implementation.
    #[inline(always)]
    pub fn write(&mut self, off: u32, v: u32) {
        let off = self.translate(off);
        let (old, old_enable) = (self.out, self.enable);
        match off {
            0x4 => self.out = (self.out & !0xffff_ffff) | v as u64,
            0x8 => self.out |= v as u64,
            0xc => self.out &= !(v as u64),
            0x10 => self.out = (self.out & 0xffff_ffff) | ((v as u64 & (self.mask() >> 32)) << 32),
            0x14 => self.out |= (v as u64) << 32,
            0x18 => self.out &= !((v as u64) << 32),
            0x20 => { self.enable = (self.enable & !0xffff_ffff) | v as u64; }
            0x24 => self.enable |= v as u64,
            0x28 => self.enable &= !(v as u64),
            0x2c => self.enable = (self.enable & 0xffff_ffff) | ((v as u64 & (self.mask() >> 32)) << 32),
            0x30 => self.enable |= (v as u64) << 32,
            0x34 => self.enable &= !((v as u64) << 32),
            0x44 => self.status = (self.status & !0xffff_ffff) | v as u64,
            0x48 => self.status |= v as u64,
            0x4c => self.status &= !(v as u64),
            0x50 => self.status = (self.status & 0xffff_ffff) | ((v as u64) << 32),
            0x54 => self.status |= (v as u64) << 32,
            0x58 => self.status &= !((v as u64) << 32),
            0x74..=0x134 => self.set_pin_config(((off - 0x74) / 4) as usize, v),
            0x154..=0x550 => {
                self.func_in_sel[((off - 0x154) / 4) as usize] = v;
                self.matrix_input_pins = self.func_in_sel.iter().fold(0, |mask, &sel| {
                    let pin = sel & (self.input_select / 2 - 1);
                    if sel & self.input_select != 0 && pin < self.pins as u32 { mask | (1 << pin) } else { mask }
                });
            },
            0x554..=0x614 => self.func_out_sel[((off - 0x554) / 4) as usize] = v,
            // GPIO_EXT ETM bindings: canonical block +0xf00 map (C6/P4), or the
            // `etm_ext` map above (C61).
            0xf18..=0xf34 if self.etm && self.layout.etm_ext => self.etm_event_cfg[((off - 0xf18) / 4) as usize] = v,
            0xf58..=0xf6c if self.etm && self.layout.etm_ext => self.etm_task_cfg[((off - 0xf58) / 4) as usize] = v,
            0xf60..=0xf7c if self.etm && !self.layout.etm_ext => self.etm_event_cfg[((off - 0xf60) / 4) as usize] = v,
            0xfa0..=0xfd4 if self.etm && !self.layout.etm_ext => self.etm_task_cfg[((off - 0xfa0) / 4) as usize] = v,
            _ => self.ram.write(off, v),
        }
        // enable changes also change what's visible on pins
        if matches!(off, 0x4 | 0x8 | 0xc | 0x10 | 0x14 | 0x18 | 0x20 | 0x24 | 0x28 | 0x2c | 0x30 | 0x34) { self.note_out(old, old_enable); self.resolve((old ^ self.out) | (old_enable ^ self.enable), self.matrix_input_pins | self.etm_event_pins()); }
    }
}

impl Default for Gpio { fn default() -> Self { Self::new() } }

impl Device for Gpio {
    fn read(&mut self, off: u32) -> u32 { Gpio::read(self, off) }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect { Gpio::write(self, off, v); WriteEffect::NONE }
    fn irq_sources(&self) -> u64 { self.irq() as u64 }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// A P4 pin past the S3 map: its PIN register through `set_pin_config`, a falling edge on it
    /// latched in STATUS1 and raising the interrupt, cleared by STATUS1_W1TC.
    #[test]
    fn a_57_pin_matrix_raises_pin_50() {
        let mut g = Gpio::with_pins(57);
        assert!(g.level(50) && !g.level(57));
        g.set_pin_config(50, 2 << 7 | 1 << 13);              // INT_TYPE negedge, INT_ENA core 0
        assert!(!g.set_input(57, false));
        assert!(g.set_input(50, false));
        assert!(g.irq());
        assert_eq!(g.read(0x50), 1 << (50 - 32));
        g.write(0x58, 1 << (50 - 32));
        assert!(!g.irq());
        let mut s3 = Gpio::new();
        assert!(!s3.set_input(50, false) && !s3.level(49));
    }
    /// The C5 layout puts the matrix tables at the C5 header offsets (FUNC0_IN_SEL_CFG
    /// +0x2d4, FUNC0_OUT_SEL_CFG +0xad4; gpio_reg.h:2787,6141, IDF v5.5.4 esp32c5), keeps
    /// the 256 software-signal fill, and leaves the canonical offsets as plain storage.
    #[test]
    fn c5_layout_places_matrix_tables_at_c5_offsets() {
        let mut g = Gpio::with_layout(29, GpioLayout::C5);
        assert_eq!(g.layout, GpioLayout::C5);
        assert_eq!(g.input_select, 0x100);
        assert_eq!(g.func_out_sel[0], 256);
        g.write(0xad4, 64);
        assert_eq!(g.func_out_sel[0], 64);
        assert_eq!(g.read(0xad4), 64);
        g.write(0x2d4 + 6 * 4, 0x100 | 3);
        assert_eq!(g.func_in_sel[6], 0x100 | 3);
        assert_eq!(g.read(0x2d4 + 6 * 4), 0x100 | 3);
        g.write(0x554, 7);
        assert_eq!(g.func_out_sel[0], 64, "the C6 offset is storage on the C5 map");
        assert_eq!(g.read(0x554), 7);
        // Low blocks at the C5 offsets (ENABLE +0x34, IN +0x64, STATUS +0x74,
        // PROCPU_INT +0xa4, PIN0 +0xd4; gpio_reg.h:137,235,266,380,496).
        assert_eq!((g.layout.enable, g.layout.input, g.layout.status, g.layout.procpu_int, g.layout.pin0), (0x34, 0x64, 0x74, 0xa4, 0xd4));
        g.write(0x38, 1 << 5); // ENABLE_W1TS
        assert_eq!(g.enable & (1 << 5), 1 << 5);
        assert_eq!(g.read(0x34), 1 << 5, "ENABLE readback at +0x34");
        g.write(0x3c, 1 << 5); // ENABLE_W1TC (canonical IN offset — C5 reg wins)
        assert_eq!(g.enable & (1 << 5), 0);
        assert_ne!(g.read(0x64) & (1 << 5), 0, "IN at +0x64 reads the reset-high input");
        g.write(0xd4 + 4 * 5, 3 << 7 | 1 << 13); // PIN5_CFG: any-edge, core0 ena
        assert_eq!(g.pin[5], 3 << 7 | 1 << 13);
        g.set_input(5, false);
        assert_eq!(g.read(0x64) & (1 << 5), 0, "IN reflects the driven low");
        assert_ne!(g.read(0x74) & (1 << 5), 0, "STATUS at +0x74 latched the edge");
        assert_ne!(g.read(0xa4) & (1 << 5), 0, "PROCPU_INT at +0xa4 sees STATUS");
        g.write(0x7c, 1 << 5); // STATUS_W1TC
        assert_eq!(g.read(0x74) & (1 << 5), 0, "STATUS_W1TC at +0x7c cleared it");
        // Canonical-only low offsets park as storage on the C5 map.
        g.write(0x20, 0x1234);
        assert_eq!(g.read(0x20), 0x1234, "canonical ENABLE offset is a gap on C5");
        assert_eq!(g.enable, 0, "parked write does not drive ENABLE");
    }
}
