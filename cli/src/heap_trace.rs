//! `--heap-trace`: host-side tracking of guest heap allocations and frees.
//!
//! # Honest scope (read before trusting a number)
//!
//! The emulator does not model the guest allocator, so this is a *call-level* tracer built from
//! ELF symbols and the per-instruction observer hook:
//!
//! * Entry PCs of the common allocator entry points (`malloc`/`calloc`/`realloc`/`free`, their
//!   reentrant `_*_r` variants and ESP-IDF's `heap_caps_*` / `heap_caps_aligned_alloc`) are
//!   resolved from the `--elf` symbol tables. Arguments are read with the core's calling-convention
//!   helper and the return value (`a0` on RISC-V, `a2` on Xtensa windowed/call0 ABIs) is read when
//!   execution reaches the caller's return address.
//! * Both the newlib and `heap_caps` tiers are hooked on purpose. ESP-IDF's `malloc` wraps
//!   `heap_caps_malloc`, so naïvely hooking both double-counts; instead only the **outermost hooked
//!   call on each core's call stack** is accounted. Inner calls (and the inner free a `realloc`
//!   performs) are ignored. Tail-call jumps that reuse the same return address replace the stack
//!   frame instead of nesting.
//! * Blocks allocated before tracing starts (the bootloader, early startup), allocator entry points
//!   the ELF stripped/inlined away, custom allocators (some MicroPython/Arduino stacks) and
//!   allocations on a core whose call unwinds through `longjmp`/an exception are missed. A free of
//!   an untracked pointer is counted as an unmatched free rather than guessed.
//! * The observer requests single-stepping (`Wants::INSN`), so a traced run is much slower than a
//!   normal one. It is a diagnostic, not a throughput mode.
//!
//! There is no runtime control channel in this CLI (docs/cli.md notes the missing `--control-tcp`),
//! so there is no live `heap mark/diff/report` socket. The report is printed at exit. In verdict
//! YAML runs the equivalent marks/diffs are available as `control: heap-mark NAME` and
//! `control: heap-report` steps; the mark snapshots and their diffs are rendered in the final
//! report.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use emu_core::{Bus, Core};
use esp_soc::{Ctx, Machine, Observer, Soc, Wants};

/// The allocator functions we understand. The size argument differs for aligned allocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Hook {
    /// `malloc(size)` -> ptr
    Malloc,
    /// `calloc(nmemb, size)` -> ptr
    Calloc,
    /// `realloc(ptr, size)` -> ptr
    Realloc,
    /// `free(ptr)`
    Free,
    /// `aligned_alloc(alignment, size)` / `heap_caps_aligned_alloc(alignment, size, caps)` -> ptr
    AlignedMalloc,
}

impl Hook {
    fn label(self) -> &'static str {
        match self {
            Hook::Malloc => "malloc",
            Hook::Calloc => "calloc",
            Hook::Realloc => "realloc",
            Hook::Free => "free",
            Hook::AlignedMalloc => "aligned_alloc",
        }
    }
}

/// One hooked call currently executing on a core.
#[derive(Debug, Clone)]
struct Frame {
    /// Caller return address captured at entry (the instruction after the call).
    ra: u32,
    hook: Hook,
    /// First two argument registers at entry (meaning depends on `hook`).
    a0: u32,
    a1: u32,
    /// Outermost hooked frame on this core: only it produces an accounting event.
    outer: bool,
}

/// A block still allocated at the end of the run (or at a mark).
#[derive(Debug, Clone)]
struct Block {
    size: u32,
    /// Containing function of the return address (the allocation's call site), from ELF symbols;
    /// a raw `0x…` address is stored when symbols are resolved later, at render time.
    site: String,
    hook: Hook,
}

/// A `control: heap-mark` snapshot and its label.
#[derive(Debug, Clone)]
struct Mark {
    name: String,
    live: HashMap<u32, (u32, String)>,
}

/// The tracer state. Shared by the machine observer and the CLI report/mark commands.
pub struct HeapTrace {
    /// Entry PC -> hook kind.
    sites: HashMap<u32, Hook>,
    /// Human-readable name for each hooked PC, for the "what was hooked" report line.
    hooked_names: Vec<String>,
    /// Per-core stack of hooked calls (indexed by core index).
    stacks: Vec<Vec<Frame>>,
    /// ptr -> live block.
    live: HashMap<u32, Block>,
    marks: Vec<Mark>,
    // cumulative counters
    pub alloc_calls: u64,
    pub calloc_calls: u64,
    pub realloc_calls: u64,
    pub free_calls: u64,
    /// Sum of requested bytes over successful malloc/calloc/aligned/realloc-new-block events.
    pub bytes_allocated: u64,
    /// Sum of bytes removed from `live` by free/realloc.
    pub bytes_freed: u64,
    /// Allocator returned NULL (or realloc failed).
    pub failed_allocs: u64,
    /// free/realloc of a pointer we do not track (allocated before attach, missed, or double free).
    pub unmatched_frees: u64,
    /// realloc whose returned pointer differed from the old one.
    pub realloc_moves: u64,
}

/// The [`Observer`] the machine runs every instruction; all logic lives in [`HeapTrace`].
pub struct HeapObserver(pub Arc<Mutex<HeapTrace>>);

impl<S: Soc> Observer<S> for HeapObserver {
    fn name(&self) -> &'static str { "heap-trace" }
    fn wants(&self) -> Wants { Wants::INSN }
    fn on_insn(&mut self, cx: &Ctx, core: usize, cpu: &S::Core, bus: &mut S::Bus, pc: u32) -> Option<esp_soc::Stop> {
        // A poisoned lock means our own tracer panicked; recover the data instead of panicking
        // on every guest instruction (guest-controlled execution must not take the CLI down).
        let mut ht = self.0.lock().unwrap_or_else(|e| e.into_inner());
        ht.on_insn(cx, core, cpu, bus, pc);
        None
    }
}

/// Resolve every known allocator symbol and attach the observer. Returns the shared trace.
pub fn install<S: Soc>(m: &mut Machine<S>) -> Arc<Mutex<HeapTrace>> {
    let mut sites: HashMap<u32, Hook> = HashMap::new();
    let mut hooked_names: Vec<String> = Vec::new();
    // Order only affects the "hooked:" diagnostic line; the outermost-call rule makes tier
    // overlap (newlib wrapping heap_caps) harmless.
    let candidates: &[(&str, Hook)] = &[
        ("malloc", Hook::Malloc),
        ("calloc", Hook::Calloc),
        ("realloc", Hook::Realloc),
        ("free", Hook::Free),
        ("_malloc_r", Hook::Malloc),
        ("_calloc_r", Hook::Calloc),
        ("_realloc_r", Hook::Realloc),
        ("_free_r", Hook::Free),
        ("heap_caps_malloc", Hook::Malloc),
        ("heap_caps_calloc", Hook::Calloc),
        ("heap_caps_realloc", Hook::Realloc),
        ("heap_caps_free", Hook::Free),
        ("heap_caps_aligned_alloc", Hook::AlignedMalloc),
        ("heap_caps_aligned_calloc", Hook::Calloc),
        ("aligned_alloc", Hook::AlignedMalloc),
        ("posix_memalign", Hook::AlignedMalloc), // not signature-exact; last-resort, usually absent
    ];
    for (name, hook) in candidates {
        let Some(addr) = m.sym_addr(name) else { continue };
        match sites.get(&addr) {
            Some(existing) if existing == hook => {}
            Some(existing) => {
                eprintln!("[heap] warning: symbol {name}@{addr:#010x} maps to {hook:?} but that address is already hooked as {existing:?}; keeping the first");
                continue;
            }
            None => {
                sites.insert(addr, *hook);
                hooked_names.push(format!("{name}@{addr:#010x}"));
            }
        }
    }
    hooked_names.sort();
    let ht = Arc::new(Mutex::new(HeapTrace {
        sites, hooked_names, stacks: Vec::new(), live: HashMap::new(), marks: Vec::new(),
        alloc_calls: 0, calloc_calls: 0, realloc_calls: 0, free_calls: 0, bytes_allocated: 0,
        bytes_freed: 0, failed_allocs: 0, unmatched_frees: 0, realloc_moves: 0,
    }));
    m.add_observer(Box::new(HeapObserver(ht.clone())));
    ht
}

impl HeapTrace {
    /// True when at least one allocator entry point was found in the ELF symbols.
    pub fn has_hooks(&self) -> bool { !self.sites.is_empty() }

    /// Snapshot the live set under `name` for the final mark/diff report.
    pub fn mark(&mut self, name: String) {
        let live = self.live.iter().map(|(p, b)| (*p, (b.size, b.site.clone()))).collect();
        self.marks.push(Mark { name, live });
    }

    fn ensure_stack(&mut self, core: usize) -> &mut Vec<Frame> {
        if self.stacks.len() <= core { self.stacks.resize_with(core + 1, Vec::new); }
        &mut self.stacks[core]
    }

    /// The return-value register per architecture: `a0` on RISC-V, `a2` on Xtensa (the register
    /// dump exposes logical ABI names on both).
    fn return_value<C: Core>(cpu: &C) -> u32 {
        let mut regs: Vec<(&'static str, u32)> = Vec::new();
        cpu.regs(&mut regs);
        let riscv = regs.iter().any(|(n, _)| *n == "ra");
        let want = if riscv { "a0" } else { "a2" };
        regs.iter().find(|(n, _)| *n == want).map(|(_, v)| *v).unwrap_or(0)
    }

    fn on_insn<C: Core, B: Bus>(&mut self, _cx: &Ctx, core: usize, cpu: &C, bus: &mut B, pc: u32) {
        // 1. A hooked call whose return address is the current PC has just returned: read its
        //    result before the caller instruction executes.
        if let Some(stack) = self.stacks.get_mut(core) {
            if let Some(frame) = stack.pop_if(|f| f.ra == pc) {
                self.complete(frame, cpu);
            }
        }
        // 2. Entering a hooked allocator function.
        let Some(&hook) = self.sites.get(&pc) else { return };
        let a0 = cpu.arg(bus, 0);
        let a1 = cpu.arg(bus, 1);
        let ra = cpu.return_address(bus);
        // A tail call (e.g. realloc -> free) jumps to the next function with the same caller RA:
        // replace the current frame, preserving its outermost status. The stack borrow is scoped
        // so the free accounting below can borrow `self` mutably again.
        let outer = {
            let stack = self.ensure_stack(core);
            match stack.last() {
                Some(top) if top.ra == ra => {
                    let outer = top.outer;
                    stack.pop();
                    outer
                }
                Some(_) => false,
                None => true,
            }
        };
        // Free is fully described by its argument: account at entry so a free that does not return
        // normally (panic inside the allocator) is still reflected, and update the live set.
        if hook == Hook::Free && outer {
            self.free_calls += 1;
            self.do_free(a0);
        }
        self.ensure_stack(core).push(Frame { ra, hook, a0, a1, outer });
    }

    fn complete<C: Core>(&mut self, frame: Frame, cpu: &C) {
        if !frame.outer { return; } // inner tier call: the outer wrapper owns accounting
        match frame.hook {
            Hook::Free => {} // counted at entry
            Hook::Malloc | Hook::AlignedMalloc => {
                let size = if frame.hook == Hook::AlignedMalloc { frame.a1 } else { frame.a0 };
                let ptr = Self::return_value(cpu);
                self.alloc_calls += 1;
                self.record_alloc(ptr, size, frame.ra, frame.hook);
            }
            Hook::Calloc => {
                let ptr = Self::return_value(cpu);
                let size = frame.a0.saturating_mul(frame.a1);
                self.calloc_calls += 1;
                self.record_alloc(ptr, size, frame.ra, Hook::Calloc);
            }
            Hook::Realloc => {
                let ptr = Self::return_value(cpu);
                self.realloc_calls += 1;
                self.record_realloc(frame.a0, frame.a1, ptr, frame.ra);
            }
        }
    }

    fn record_alloc(&mut self, ptr: u32, size: u32, ra: u32, hook: Hook) {
        if ptr == 0 {
            if size != 0 { self.failed_allocs += 1; }
            return;
        }
        if let Some(old) = self.live.remove(&ptr) {
            // An allocator should not hand out a live pointer; if it does, replace it and count
            // the old bytes as released to keep totals coherent.
            self.bytes_freed += old.size as u64;
            self.unmatched_frees += 1;
        }
        self.bytes_allocated += size as u64;
        // Store the raw return address; render() resolves it against the machine's ELF symbols,
        // which also handles symbol re-selection after a reboot.
        self.live.insert(ptr, Block { size, site: format!("{ra:#010x}"), hook });
    }

    fn record_realloc(&mut self, old_ptr: u32, new_size: u32, new_ptr: u32, ra: u32) {
        if old_ptr == 0 {
            self.record_alloc(new_ptr, new_size, ra, Hook::Realloc);
            return;
        }
        if new_ptr == 0 {
            // Realloc failure: the original block is still live.
            self.failed_allocs += 1;
            return;
        }
        if let Some(b) = self.live.remove(&old_ptr) { self.bytes_freed += b.size as u64; }
        else { self.unmatched_frees += 1; }
        if new_ptr != old_ptr { self.realloc_moves += 1; }
        self.bytes_allocated += new_size as u64;
        self.live.insert(new_ptr, Block { size: new_size, site: format!("{ra:#010x}"), hook: Hook::Realloc });
    }

    fn do_free(&mut self, ptr: u32) {
        if ptr == 0 { return; } // free(NULL) is a no-op
        match self.live.remove(&ptr) {
            Some(b) => { self.bytes_freed += b.size as u64; }
            None => { self.unmatched_frees += 1; }
        }
    }

    // --------------------------------------------------------------- rendering

    /// The report. `resolve` maps a stored return address to an ELF function name; blocks whose
    /// site was stored as a raw address are resolved here so the symbol map can be the machine's
    /// current one at exit.
    pub fn render(&self, symbols: &BTreeMap<u32, String>) -> String {
        let resolve = |s: &str| -> String {
            // Sites are either already function names or a hex return address.
            if let Some(hex) = s.strip_prefix("0x") {
                if let Ok(ra) = u32::from_str_radix(hex, 16) {
                    return match symbols.range(..=ra).next_back() {
                        Some((a, n)) if ra - a < 0x10000 => n.clone(),
                        _ => s.to_string(),
                    };
                }
            }
            s.to_string()
        };
        let mut out = String::new();
        out.push_str("[heap] host-side guest heap trace (call-level; see cli/src/heap_trace.rs for limits)\n");
        if self.hooked_names.is_empty() {
            out.push_str("[heap] no allocator symbols (malloc/calloc/realloc/free/heap_caps_*) found in the --elf files;\n");
            out.push_str("[heap] nothing tracked. Pass an unstripped application ELF with those symbols.\n");
            return out;
        }
        out.push_str(&format!("[heap] hooked: {}\n", self.hooked_names.join(", ")));
        let live_bytes: u64 = self.live.values().map(|b| b.size as u64).sum();
        out.push_str(&format!(
            "[heap] calls: {} malloc/aligned, {} calloc, {} realloc, {} free; cumulative {} B allocated, {} B freed\n",
            self.alloc_calls, self.calloc_calls, self.realloc_calls, self.free_calls, self.bytes_allocated, self.bytes_freed));
        out.push_str(&format!(
            "[heap] live at exit: {} block(s), {} B; failed allocs: {}; unmatched frees: {} (untracked pointer, double free or pre-trace block); realloc moves: {}\n",
            self.live.len(), live_bytes, self.failed_allocs, self.unmatched_frees, self.realloc_moves));

        // Leak table grouped by allocation function.
        let mut groups: BTreeMap<String, (u64, u64)> = BTreeMap::new();
        for b in self.live.values() {
            let e = groups.entry(resolve(&b.site)).or_default();
            e.0 += 1;
            e.1 += b.size as u64;
        }
        if groups.is_empty() {
            out.push_str("[heap] no blocks still allocated.\n");
        } else {
            out.push_str("[heap] still-allocated blocks by allocation symbol (count, bytes, symbol):\n");
            let mut sorted: Vec<_> = groups.iter().collect();
            sorted.sort_by(|a, b| b.1 .1.cmp(&a.1 .1).then_with(|| b.1 .0.cmp(&a.1 .0)));
            for (name, (count, bytes)) in sorted {
                out.push_str(&format!("[heap]   {:>5} block {:>9} B  {}\n", count, bytes, name));
            }
            // The largest individual blocks make the grouped table actionable.
            let mut blocks: Vec<(u32, &Block)> = self.live.iter().map(|(p, b)| (*p, b)).collect();
            blocks.sort_by_key(|b| std::cmp::Reverse(b.1.size));
            out.push_str("[heap] largest live blocks:\n");
            for (ptr, b) in blocks.iter().take(20) {
                out.push_str(&format!("[heap]   {:#010x} {:>9} B  {} via {}\n", ptr, b.size, resolve(&b.site), b.hook.label()));
            }
            if blocks.len() > 20 { out.push_str(&format!("[heap]   … {} more blocks omitted\n", blocks.len() - 20)); }
        }

        // Mark/diff section (verdict control: heap-mark).
        if !self.marks.is_empty() {
            out.push_str("[heap] marks (snapshot diffs; +new = allocated after the mark and still live, -gone = live at mark but freed later):\n");
            let mut prev: Option<&HashMap<u32, (u32, String)>> = None;
            for mark in &self.marks {
                let bytes: u64 = mark.live.values().map(|(s, _)| *s as u64).sum();
                let (new_n, new_b, gone_n, gone_b) = match prev {
                    None => (mark.live.len() as u64, bytes, 0u64, 0u64),
                    Some(p) => {
                        let mut nn = 0u64; let mut nb = 0u64; let mut gn = 0u64; let mut gb = 0u64;
                        for (ptr, (size, _)) in &mark.live {
                            if !p.contains_key(ptr) { nn += 1; nb += *size as u64; }
                        }
                        for (ptr, (size, _)) in p {
                            if !mark.live.contains_key(ptr) { gn += 1; gb += *size as u64; }
                        }
                        (nn, nb, gn, gb)
                    }
                };
                out.push_str(&format!(
                    "[heap]   {}: {} blocks / {} B; +{} / +{} B since previous mark, -{} / -{} B freed\n",
                    mark.name, mark.live.len(), bytes, new_n, new_b, gone_n, gone_b));
                prev = Some(&mark.live);
            }
        }
        out.push_str("[heap] note: call-level subset — pre-trace/bootloader blocks, stripped or custom allocators are missed; no live control channel, report is CLI-only at exit.\n");
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trace_with_live() -> HeapTrace {
        let mut ht = HeapTrace {
            sites: HashMap::new(), hooked_names: vec!["malloc@0x40000000".into()],
            stacks: Vec::new(), live: HashMap::new(), marks: Vec::new(),
            alloc_calls: 0, calloc_calls: 0, realloc_calls: 0, free_calls: 0,
            bytes_allocated: 0, bytes_freed: 0, failed_allocs: 0, unmatched_frees: 0, realloc_moves: 0,
        };
        ht.live.insert(0x3fca_0000, Block { size: 512, site: "app_main".into(), hook: Hook::Malloc });
        ht.live.insert(0x3fca_0200, Block { size: 128, site: "app_main".into(), hook: Hook::Calloc });
        ht.live.insert(0x3fca_0300, Block { size: 64, site: "sensor_task".into(), hook: Hook::Malloc });
        ht
    }

    #[test]
    fn report_groups_live_blocks_by_symbol() {
        let ht = trace_with_live();
        let r = ht.render(&BTreeMap::new());
        assert!(r.contains("3 block(s), 704 B"), "{r}");
        assert!(r.contains("2 block"), "{r}");
        assert!(r.contains("app_main"), "{r}");
        assert!(r.contains("sensor_task"), "{r}");
        assert!(r.contains("still-allocated blocks by allocation symbol"), "{r}");
    }

    #[test]
    fn free_removes_blocks_and_counts_unmatched() {
        let mut ht = trace_with_live();
        ht.do_free(0x3fca_0000);
        assert_eq!(ht.live.len(), 2);
        assert_eq!(ht.bytes_freed, 512);
        ht.do_free(0xdead_beef);
        assert_eq!(ht.unmatched_frees, 1);
        ht.do_free(0); // free(NULL) is not an unmatched free
        assert_eq!(ht.unmatched_frees, 1);
    }

    #[test]
    fn marks_diff_new_and_gone() {
        let mut ht = trace_with_live();
        ht.mark("first".into());
        ht.do_free(0x3fca_0300); // sensor block gone
        ht.record_alloc(0x3fca_0400, 256, 0x4000_1234, Hook::Malloc); // new raw-RA site
        ht.mark("second".into());
        let r = ht.render(&BTreeMap::from([(0x4000_1200, "sensor_init".to_string())]));
        assert!(r.contains("first: 3 blocks / 704 B"), "{r}");
        assert!(r.contains("second: 3 blocks / 896 B"), "{r}");
        assert!(r.contains("+1 / +256 B"), "{r}");
        assert!(r.contains("-1 / -64 B"), "{r}");
        // The raw return address resolves through the symbol map to its containing function.
        assert!(r.contains("sensor_init"), "{r}");
    }

    #[test]
    fn empty_trace_says_what_is_missing() {
        let ht = HeapTrace {
            sites: HashMap::new(), hooked_names: Vec::new(), stacks: Vec::new(), live: HashMap::new(),
            marks: Vec::new(), alloc_calls: 0, calloc_calls: 0, realloc_calls: 0, free_calls: 0,
            bytes_allocated: 0, bytes_freed: 0, failed_allocs: 0, unmatched_frees: 0, realloc_moves: 0,
        };
        let r = ht.render(&BTreeMap::new());
        assert!(r.contains("no allocator symbols"), "{r}");
    }
}
