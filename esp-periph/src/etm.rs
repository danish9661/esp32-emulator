//! Event Task Matrix: fifty channels routing a peripheral event to another peripheral's task
//! with no CPU involvement. Channel i fires its task when event `evt[i]` occurs, while enabled.
//!
//! Register layout (IDF v5.5.4 `components/soc/esp32{c6,p4}/register/soc/soc_etm_reg.h`):
//! channel-enable words at 0x00..0x18 (0/0xc direct, 0x4/0x10 set, 0x8/0x14 clear), per-channel
//! event/task id words at 0x18 + 8*i (+4), then CLK_EN and DATE. The P4 adds event/task trigger
//! status words from 0x1a8 (hw_ver3/soc/soc_etm_reg.h; ETM_LL_SUPPORT_STATUS in
//! hal/esp32p4/include/hal/etm_ll.h). Bases: DR_REG_SOC_ETM_BASE 0x60013000 on the C6
//! (soc/esp32c6/register/soc/reg_base.h:32), HPPERIPH1 + 0x15000 = 0x500d5000 on the P4
//! (soc/esp32p4/register/hw_ver3/soc/reg_base.h:10,101), 0x20393000 on the S31 (IDF v6.1
//! reg_base.h DR_REG_SOC_ETM_BASE; status words at +0x1a8/+0x210, DATE +0x274). Event/task ids are per-chip assignments
//! in soc/<chip>/include/soc/soc_etm_source.h (IDF v5.5.4); the decode below covers the ids the
//! IDF drivers use — GPTimer alarm events and start/stop/alarm-enable/reload/capture tasks,
//! systimer compares, GPIO edge events and set/clear/toggle tasks, MCPWM timer TEZ/TEP and
//! comparator TEA/TEB events and compare-update/sync/period-update tasks, the C6 APB SAR ADC
//! sample/start/stop tasks and the C6 GDMA start tasks. Every other id is unmodelled: enabling
//! such a channel warns once.
use crate::device::{Device, WriteEffect};
use crate::regram::RegRam;

pub const ETM_CHANNELS: usize = 50;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EtmLayout {
    /// ESP32-C6 (and H2, whose soc_etm_source.h is identical): 50 channels, no status registers.
    C6,
    /// ESP32-C5 (IDF v5.5.4): 50 channels, 8-bit id fields, and — unlike the C6 — P4-style
    /// trigger-status words: EVT_ST0..4 at +0x1a8, TASK_ST0..4 at +0x1d0, CLK_EN at +0x1f8,
    /// DATE at +0x1fc = 36770433 (soc_etm_reg.h:2297/4525/6843/6856-6857). Its
    /// soc_etm_source.h numbering differs from the C6 in every non-GPIO block (see the
    /// decode arms below), so it must not reuse the C6 layout.
    C5,
    /// ESP32-P4: 50 channels, per-id trigger status registers, two MCPWM groups, both timers
    /// of each timer group carry ETM ids.
    P4,
    /// ESP32-S31 (IDF v6.1 fff9895c soc_etm_reg.h / soc_etm_source.h): 50 channels, trigger
    /// status words like the P4 but at S31 offsets (EVT_ST0..12 at +0x1a8, TASK_ST0..11 at
    /// +0x210, CLK_EN +0x270, DATE +0x274 = 38801984), both timers of both groups carry ETM
    /// ids, and event/task ids are 9-bit fields (soc_etm_reg.h CH49_EVT_ID [8:0]), so ids
    /// are stored as u16 here (the C6/P4 layouts mask the register write to 8 bits).
    S31,
    /// ESP32-C61 (IDF v5.5.4): 50 channels, EVT_ST0..3 at +0x1a8, TASK_ST0..4 at +0x1c8,
    /// CLK_EN at +0x1f0, DATE at +0x1f4 = 36737361
    /// (soc/esp32c61/register/soc/soc_etm_reg.h:2597/4689/7097/7111-7112), 7-bit event-id
    /// fields ([6:0], :1398; task ids stay 8-bit, :1410). Its soc_etm_source.h numbering
    /// differs from the C6 in every non-GPIO block and defines no MCPWM ids at all, so it
    /// must not reuse the C6 layout.
    C61,
}

/// A modelled ETM event id, decoded for one chip (`soc_etm_source.h`, IDF v5.5.4).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EtmEvent {
    GpioRise(u8),
    GpioFall(u8),
    GpioAny(u8),
    /// Timer-group alarm match (the only GPTimer event type, GPTIMER_ETM_EVENT_ALARM_MATCH).
    GptimerAlarm { group: u8, timer: u8 },
    SystimerCmp(u8),
    McpwmTez { group: u8, timer: u8 },
    McpwmTep { group: u8, timer: u8 },
    McpwmCmp { group: u8, oper: u8, cmp: u8 },
    /// MCPWM timer stop (S31 only): the one-shot start modes reaching TEZ/TEP.
    McpwmTimerStop { group: u8, timer: u8 },
    /// MCPWM timer timestamp compare A (cmp 0) / B (cmp 1) (S31 only).
    McpwmTimerCmp { group: u8, timer: u8, cmp: u8 },
    /// LEDC duty-change end (S31 only).
    LedcDutyEnd { group: u8, channel: u8 },
    /// LEDC overflow-count pulse (S31 only): every OVF_NUM+1 wraps of the channel timer.
    LedcOvfPls { group: u8, channel: u8 },
    /// LEDC timer overflow (S31 only): each wrap of the timer counter.
    LedcTimeOvf { group: u8, timer: u8 },
    /// LEDC timer compare (S31 only): each match of TIMERn_CMP.
    LedcTimerCmp { group: u8, timer: u8 },
    /// PDMA (AHB: 5 channels, AXI: 3) transfer completions (S31 only). The FIFO
    /// empty/full events have no counter in the shared GDMA model and stay undecoded;
    /// descriptor-error is not an ETM event id at all.
    AhbInDone(u8),
    AhbInSucEof(u8),
    AhbOutDone(u8),
    AhbOutEof(u8),
    AhbOutTotalEof(u8),
    AxiInDone(u8),
    AxiInSucEof(u8),
    AxiOutDone(u8),
    AxiOutEof(u8),
    AxiOutTotalEof(u8),
    /// GDMA (C6/H2/C5) channel completions, counted by the shared GDMA model
    /// ([IN_DONE, IN_SUC_EOF] per in channel, [OUT_DONE, OUT_EOF, OUT_TOTAL_EOF]
    /// per out channel); the FIFO empty/full events have no counters there and
    /// stay undecoded.
    GdmaInDone(u8),
    GdmaInSucEof(u8),
    GdmaOutDone(u8),
    GdmaOutEof(u8),
    GdmaOutTotalEof(u8),
    /// SARADC conversion done (S31 only; the threshold events stay undecoded: the
    /// monitor registers are storage in the S31 model).
    AdcDone(u8),
    /// SARADC start (S31 only): a TRIGGER_START write for the unit.
    AdcStart(u8),
    /// SARADC DIGI monitor threshold crossings (C6/H2/C5): monitor n's
    /// monitored-channel conversion is above its HIGH threshold / below its
    /// LOW threshold. S31 keeps these undecoded (CHANNEL is `need_des` and
    /// its adc_ll.h has no monitor programming — see the S31 decode arm).
    AdcAboveThresh(u8),
    AdcBelowThresh(u8),
    /// C5 analog-comparator zero-detector crosses (GPIO_EVT_ZERO_DET_POS0/NEG0, comparator 0).
    AnaCmprPos(u8),
    AnaCmprNeg(u8),
}

/// A modelled ETM task id, decoded for one chip (`soc_etm_source.h`, IDF v5.5.4).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EtmTask {
    GpioSet(u8),
    GpioClear(u8),
    GpioToggle(u8),
    GptimerStart { group: u8, timer: u8 },
    GptimerStop { group: u8, timer: u8 },
    GptimerEnAlarm { group: u8, timer: u8 },
    GptimerReload { group: u8, timer: u8 },
    GptimerCapture { group: u8, timer: u8 },
    McpwmSync { group: u8, timer: u8 },
    McpwmPeriodUp { group: u8, timer: u8 },
    McpwmCmprUp { group: u8, oper: u8, cmp: u8 },
    /// MCPWM one-shot trip task (S31 only): toggle TZ_FORCE_OST in FHn_CFG1.
    McpwmTzOst { group: u8, oper: u8 },
    /// MCPWM one-shot trip clear task (S31 only): set TZ_CLR_OST in FHn_CFG1.
    McpwmClrOst { group: u8, oper: u8 },
    /// MCPWM capture software-trigger task (S31 only): set CAPn_SW in CAP_CHn_CFG.
    McpwmCap { group: u8, channel: u8 },
    /// MCPWM timer timestamp update task (S31 only): latch TIMERn_CFG2/3 shadow
    /// A (cmp 0) or B (cmp 1) into the active register.
    McpwmTimerUp { group: u8, timer: u8, cmp: u8 },
    /// MCPWM all-generators stop task: all timers stop counting and the PWM
    /// signals output by all operators remain unchanged (C6 TRM Table 36.3-8;
    /// S31 TRM Table 31.3-8, same wording). There is no GEN_STOP control bit
    /// in mcpwm_reg.h (TASK_EN bit 6 `TASK_GEN_STOP_EN` is the receive
    /// enable only), so the stop is dispatch-side state in the MCPWM model:
    /// its tick freezes (counter/output snapshot unchanged) until a guest
    /// TIMERn_CFG1 start write restarts a timer.
    McpwmGenStop { group: u8 },
    /// APB SAR ADC sample trigger (the shared model has one controller word; the unit is
    /// carried for the register write only).
    AdcSample(u8),
    AdcStart(u8),
    AdcStop(u8),
    GdmaInStart(u8),
    GdmaOutStart(u8),
    /// LEDC timer control tasks (S31 only): RST sets TIMERn_CONF.RST, PAUSE sets
    /// TIMERn_CONF.PAUSE, RESUME clears PAUSE (ledc_reg.h TIMER0_PAUSE/RST).
    LedcTimerRst { group: u8, timer: u8 },
    LedcTimerResume { group: u8, timer: u8 },
    LedcTimerPause { group: u8, timer: u8 },
    /// LEDC timer resolution update (S31 only): sets TIMERn_CONF.PARA_UP.
    LedcTimerResUpdate { group: u8, timer: u8 },
    /// LEDC timer capture (S31 only): latch the counter into TIMERn_CNT_CAP.
    LedcTimerCap { group: u8, timer: u8 },
    /// LEDC signal-output disable (S31 only): clear CHn_CONF0.SIG_OUT_EN.
    LedcSigOutDis { group: u8, channel: u8 },
    /// LEDC overflow-counter reset (S31 only): set CHn_CONF0.OVF_CNT_RESET (WT).
    LedcOvfCntRst { group: u8, channel: u8 },
    /// LEDC gamma tasks (S31 only): restart a running fade from range 0, pause
    /// it (GAMMA_PAUSE WT), or resume it (GAMMA_RESUME WT).
    LedcGammaRestart { group: u8, channel: u8 },
    /// LEDC duty-scale update (S31 only): restart generation of the fading
    /// PWM from the DUTY value using the currently programmed gamma ranges
    /// (S31 TRM §30.5: "restarts generation of fading PWM signals according
    /// to the newly configured LEDC_CHn_GAMMA_SCALE field" — the SCALE bits
    /// [20:11] of the GAMMA_RAM range words, which the S31 model reads live;
    /// there is no scale shadow register or latch bit, EVT_TASK_EN0 bits
    /// 31:24 are the receive enables only).
    LedcDutyScaleUp { group: u8, channel: u8 },
    LedcGammaPause { group: u8, channel: u8 },
    LedcGammaResume { group: u8, channel: u8 },
    /// PDMA channel LINK starts (S31 only): the AXI (3ch) and AHB (5ch) engines are
    /// distinct blocks, so the start tasks carry their engine.
    AhbInStart(u8),
    AhbOutStart(u8),
    AxiInStart(u8),
    AxiOutStart(u8),
    /// Systimer counter reload (S31 only): unit := its LOAD value (the UNITn_LOAD
    /// register write, systimer_reg.h:455-480).
    SystimerCntUpd(u8),
}

pub struct Etm {
    pub layout: EtmLayout,
    evt: [u16; ETM_CHANNELS],
    task: [u16; ETM_CHANNELS],
    /// Bit i = channel i enabled (50 channels fit one word; the AD0/AD1 split is at 32).
    ena: u64,
    /// EVT_ST / TASK_ST words, bit (id % 32) of word (id / 32): 8 words serve the P4;
    /// the array is 16 wide for the S31's EVT_ST0..12 / TASK_ST0..11 (ids to 511).
    pub evt_st: [u32; 16],
    pub task_st: [u32; 16],
    /// Channels already warned about for an unmodelled event or task.
    pub warned: u64,
    date: u32,
    ram: RegRam,
    pub dbg: bool,
}
impl Etm {
    pub fn new(layout: EtmLayout) -> Self {
        // SOC_ETM_DATE defaults: 35664018 (esp32c6 soc_etm_reg.h), 36770433 (esp32c5
        // soc_etm_reg.h:6857), 36712497 (esp32p4 hw_ver3), 38801984 (esp32s31 soc_etm_reg.h:16453),
        // 36737361 (esp32c61 soc_etm_reg.h:7112).
        let date = match layout { EtmLayout::C6 => 35_664_018, EtmLayout::C5 => 36_770_433, EtmLayout::P4 => 36_712_497, EtmLayout::S31 => 38_801_984, EtmLayout::C61 => 36_737_361 };
        Etm { layout, evt: [0; ETM_CHANNELS], task: [0; ETM_CHANNELS], ena: 0, evt_st: [0; 16], task_st: [0; 16], warned: 0, date, ram: RegRam::new(), dbg: false }
    }
    pub fn reset(&mut self) { *self = Self::new(self.layout); }
    pub fn channel(&self, ch: usize) -> (u16, u16, bool) { (self.evt[ch], self.task[ch], self.enabled(ch)) }
    pub fn enabled(&self, ch: usize) -> bool { self.ena >> ch & 1 != 0 }
    pub fn any_enabled(&self) -> bool { self.ena != 0 }

    /// Decode an event id for this chip; None = no modelled source (including id 0).
    pub fn decode_event(&self, id: u16) -> Option<EtmEvent> {
        match id {
            1..=8 => Some(EtmEvent::GpioRise((id - 1) as u8)),
            9..=16 => Some(EtmEvent::GpioFall((id - 9) as u8)),
            17..=24 => Some(EtmEvent::GpioAny((id - 17) as u8)),
            _ => match self.layout {
                EtmLayout::C6 => match id {
                    // TIMER{group}_EVT_CNT_CMP_TIMER0 (only timer 0 has an ETM event here,
                    // hal/esp32c6/include/hal/timer_ll.h TIMER_LL_ETM_EVENT_TABLE [2][1]).
                    48 => Some(EtmEvent::GptimerAlarm { group: 0, timer: 0 }),
                    49 => Some(EtmEvent::GptimerAlarm { group: 1, timer: 0 }),
                    // ADC_EVT_EQ_ABOVE_THRESH{0,1} / EQ_BELOW_THRESH{0,1}
                    // (soc_etm_source.h:96-99; C6 TRM §39.4.1).
                    89 => Some(EtmEvent::AdcAboveThresh(0)),
                    90 => Some(EtmEvent::AdcAboveThresh(1)),
                    91 => Some(EtmEvent::AdcBelowThresh(0)),
                    92 => Some(EtmEvent::AdcBelowThresh(1)),
                    50..=52 => Some(EtmEvent::SystimerCmp((id - 50) as u8)),
                    // MCPWM_EVT_TIMER{t}_TEZ/TEP, MCPWM_EVT_OP{o}_TE{A,B} (one group).
                    61..=63 => Some(EtmEvent::McpwmTez { group: 0, timer: (id - 61) as u8 }),
                    64..=66 => Some(EtmEvent::McpwmTep { group: 0, timer: (id - 64) as u8 }),
                    67..=69 => Some(EtmEvent::McpwmCmp { group: 0, oper: (id - 67) as u8, cmp: 0 }),
                    70..=72 => Some(EtmEvent::McpwmCmp { group: 0, oper: (id - 70) as u8, cmp: 1 }),
                    // GDMA done family (soc_etm_source.h:145-165): IN_DONE 138..140,
                    // IN_SUC_EOF 141..143, OUT_DONE 150..152, OUT_EOF 153..155,
                    // OUT_TOTAL_EOF 156..158. FIFO empty/full (144..149, 159..164) have
                    // no counters in the shared GDMA model and stay undecoded. The H2's
                    // header carries the same ids (:145/:157), so this arm serves both.
                    138..=140 => Some(EtmEvent::GdmaInDone((id - 138) as u8)),
                    141..=143 => Some(EtmEvent::GdmaInSucEof((id - 141) as u8)),
                    150..=152 => Some(EtmEvent::GdmaOutDone((id - 150) as u8)),
                    153..=155 => Some(EtmEvent::GdmaOutEof((id - 153) as u8)),
                    156..=158 => Some(EtmEvent::GdmaOutTotalEof((id - 156) as u8)),
                    _ => None,
                },
                EtmLayout::C5 => match id {
                    // GPIO_EVT_ZERO_DET_POS0/NEG0 (soc_etm_source.h:33-34).
                    25 => Some(EtmEvent::AnaCmprPos(0)),
                    26 => Some(EtmEvent::AnaCmprNeg(0)),
                    // TG{g}_EVT_CNT_CMP_TIMER{t} at 47 + 2g + t (:55-58), SYSTIMER cmp at
                    // 51..53 (:59-61), MCPWM0 TEZ 57..59 / TEP 60..62 / OP TEA 63..65 /
                    // TEB 66..68 (:65-76). The one-shot TIMER_STOP events (54..56) stay
                    // undecoded: the shared up-counting MCPWM model has no stop counter.
                    47..=50 => Some(EtmEvent::GptimerAlarm { group: ((id - 47) / 2) as u8, timer: ((id - 47) % 2) as u8 }),
                    51..=53 => Some(EtmEvent::SystimerCmp((id - 51) as u8)),
                    // ADC_EVT_EQ_ABOVE_THRESH{0,1} / EQ_BELOW_THRESH{0,1}
                    // (soc_etm_source.h:99-102).
                    91 => Some(EtmEvent::AdcAboveThresh(0)),
                    92 => Some(EtmEvent::AdcAboveThresh(1)),
                    93 => Some(EtmEvent::AdcBelowThresh(0)),
                    94 => Some(EtmEvent::AdcBelowThresh(1)),
                    57..=59 => Some(EtmEvent::McpwmTez { group: 0, timer: (id - 57) as u8 }),
                    60..=62 => Some(EtmEvent::McpwmTep { group: 0, timer: (id - 60) as u8 }),
                    63..=65 => Some(EtmEvent::McpwmCmp { group: 0, oper: (id - 63) as u8, cmp: 0 }),
                    66..=68 => Some(EtmEvent::McpwmCmp { group: 0, oper: (id - 66) as u8, cmp: 1 }),
                    // GDMA done family at the C5's ids (soc_etm_source.h:125-145):
                    // IN_DONE 117..119, IN_SUC_EOF 120..122, OUT_DONE 129..131,
                    // OUT_EOF 132..134, OUT_TOTAL_EOF 135..137; FIFO ids undecoded.
                    117..=119 => Some(EtmEvent::GdmaInDone((id - 117) as u8)),
                    120..=122 => Some(EtmEvent::GdmaInSucEof((id - 120) as u8)),
                    129..=131 => Some(EtmEvent::GdmaOutDone((id - 129) as u8)),
                    132..=134 => Some(EtmEvent::GdmaOutEof((id - 132) as u8)),
                    135..=137 => Some(EtmEvent::GdmaOutTotalEof((id - 135) as u8)),
                    _ => None,
                },
                EtmLayout::C61 => match id {
                    // TG{g}_EVT_CNT_CMP_TIMER{t} at 49 + 2g + t
                    // (soc/esp32c61/include/soc/soc_etm_source.h:57-60), SYSTIMER cmp at
                    // 53..55 (:61-63). Both timers decode (silicon ids); the C61 glue fires
                    // only timer0 (TIMER_LL_ETM_EVENT_TABLE is [2][1], timer_ll.h:45-52), as
                    // on the C5. ADC_EVT_EQ_ABOVE_THRESH{0,1} / EQ_BELOW_THRESH{0,1} at
                    // 57..60 (:65-68). LEDC events (29..48), ZERO_DET (25..28) and the
                    // GDMA/REGDMA/I2S/RTC/TMPSNSR/PMU events stay undecoded: the shared
                    // LEDC model has no ETM counters here and this chip mounts no ana_cmpr.
                    49..=52 => Some(EtmEvent::GptimerAlarm { group: ((id - 49) / 2) as u8, timer: ((id - 49) % 2) as u8 }),
                    53..=55 => Some(EtmEvent::SystimerCmp((id - 53) as u8)),
                    57 => Some(EtmEvent::AdcAboveThresh(0)),
                    58 => Some(EtmEvent::AdcAboveThresh(1)),
                    59 => Some(EtmEvent::AdcBelowThresh(0)),
                    60 => Some(EtmEvent::AdcBelowThresh(1)),
                    _ => None,
                },
                EtmLayout::P4 => match id {
                    53 => Some(EtmEvent::GptimerAlarm { group: 0, timer: 0 }),
                    54 => Some(EtmEvent::GptimerAlarm { group: 0, timer: 1 }),
                    55 => Some(EtmEvent::GptimerAlarm { group: 1, timer: 0 }),
                    56 => Some(EtmEvent::GptimerAlarm { group: 1, timer: 1 }),
                    57..=59 => Some(EtmEvent::SystimerCmp((id - 57) as u8)),
                    // MCPWM{g}_EVT_TIMER{t}_TEZ/TEP (63 + 36*g / 66 + 36*g), OP{o}_TE{A,B}.
                    63..=65 => Some(EtmEvent::McpwmTez { group: 0, timer: (id - 63) as u8 }),
                    66..=68 => Some(EtmEvent::McpwmTep { group: 0, timer: (id - 66) as u8 }),
                    69..=71 => Some(EtmEvent::McpwmCmp { group: 0, oper: (id - 69) as u8, cmp: 0 }),
                    72..=74 => Some(EtmEvent::McpwmCmp { group: 0, oper: (id - 72) as u8, cmp: 1 }),
                    99..=101 => Some(EtmEvent::McpwmTez { group: 1, timer: (id - 99) as u8 }),
                    102..=104 => Some(EtmEvent::McpwmTep { group: 1, timer: (id - 102) as u8 }),
                    105..=107 => Some(EtmEvent::McpwmCmp { group: 1, oper: (id - 105) as u8, cmp: 0 }),
                    108..=110 => Some(EtmEvent::McpwmCmp { group: 1, oper: (id - 108) as u8, cmp: 1 }),
                    _ => None,
                },
                EtmLayout::S31 => match id {
                    // TG{g}_EVT_CNT_CMP_TIMER{t} at 73 + 2*g + t (both timers, both groups;
                    // soc_etm_source.h:81-84), SYSTIMER_EVT_CNT_CMP{0,1,2} at 77..79 (:85-87).
                    // LEDC{g}: EVT_DUTY_CHNG_END_CH{c} at 25 + 24g + c (:33-40, :57-64),
                    // EVT_OVF_CNT_PLS_CH{c} at 33 + 24g + c (:41-48, :65-72),
                    // EVT_TIME_OVF_TIMER{t} at 41 + 24g + t (:49-52, :73-76),
                    // EVT_TIMER{t}_CMP at 45 + 24g + t (:53-56, :77-80).
                    25..=32 => Some(EtmEvent::LedcDutyEnd { group: 0, channel: (id - 25) as u8 }),
                    33..=40 => Some(EtmEvent::LedcOvfPls { group: 0, channel: (id - 33) as u8 }),
                    41..=44 => Some(EtmEvent::LedcTimeOvf { group: 0, timer: (id - 41) as u8 }),
                    45..=48 => Some(EtmEvent::LedcTimerCmp { group: 0, timer: (id - 45) as u8 }),
                    49..=56 => Some(EtmEvent::LedcDutyEnd { group: 1, channel: (id - 49) as u8 }),
                    57..=64 => Some(EtmEvent::LedcOvfPls { group: 1, channel: (id - 57) as u8 }),
                    65..=68 => Some(EtmEvent::LedcTimeOvf { group: 1, timer: (id - 65) as u8 }),
                    69..=72 => Some(EtmEvent::LedcTimerCmp { group: 1, timer: (id - 69) as u8 }),
                    // ADC_EVT_ADC{1,2}_START at 252/253 and ADC{1,2}_DONE at
                    // 254/255 (soc_etm_source.h:260-263). The EQ_ABOVE/BELOW_THRESH
                    // events (248..251) stay unmodelled on S31 (wave-2 BLOCKED,
                    // re-checked 2026-12-15 against IDF master adc_reg.h:363-376 /
                    // adc_struct.h:345-356 and esp_hal_ana_conv esp32s31 adc_ll.h):
                    // THRES0/1 CHANNEL is documented only as "need_des" and the
                    // esp32s31 adc_ll.h has no threshold-monitor programming, so
                    // the channel-match semantics are unsourced on this chip
                    // (C5/C6/H2 source `(unit << 3) | channel` in their adc_ll.h
                    // and decode above).
                    252 => Some(EtmEvent::AdcStart(0)),
                    253 => Some(EtmEvent::AdcStart(1)),
                    254 => Some(EtmEvent::AdcDone(0)),
                    255 => Some(EtmEvent::AdcDone(1)),
                    73..=76 => Some(EtmEvent::GptimerAlarm { group: ((id - 73) / 2) as u8, timer: ((id - 73) % 2) as u8 }),
                    77..=79 => Some(EtmEvent::SystimerCmp((id - 77) as u8)),
                    // MCPWM{g} blocks of 42 ids from 80: TIMER_STOP 0..2, TEZ 3..5,
                    // TEP 6..8, timer TEA 9..11 / TEB 12..14, operator TEA 15..17 /
                    // TEB 18..20 (soc_etm_source.h:88-247; MCPWM0 TEZ :91, OP0_TEA :103).
                    // STOP and timer TEA/TEB are counted by the S31 wrapper
                    // (counters.rs: one-shot mode transition, active CFG2/3 timestamps).
                    // PDMA_AHB events (soc_etm_source.h:288-332) and PDMA_AXI events
                    // (:351-374): DONE/SUC_EOF/EOF/TOTAL_EOF per channel; FIFO_EMPTY/
                    // FULL events (AHB IN 290..299, OUT 315..324; AXI IN 349..354,
                    // OUT 364..369) stay unmodelled (wave-2 item 3, BLOCKED,
                    // re-checked 2026-12-15): S31 TRM §3.5 defines them as edges
                    // ("RX/TX FIFO changed from non-empty to empty / non-full to
                    // full") and the FIFO_STATUS registers carry FULL/EMPTY/CNT
                    // levels (ahb_dma_reg.h IN FIFO_STATUS), but the shared GDMA
                    // model moves bytes synchronously per descriptor
                    // (gdma/receive.rs, gdma/transmit.rs) with no FIFO staging
                    // between peripheral and memory — its FIFO_STATUS reads are
                    // synthetic (IN always empty, CNT 0, FULL 0; OUT empty iff
                    // not running-with-descriptor, gdma.rs:74,83 and
                    // gdma/ahb.rs:170-176) — so there is no occupancy state whose
                    // edges could be counted without inventing FIFO drain timing.
                    // LP_PDMA_AHB and DMA2D blocks likewise stay unmodelled.
                    280..=284 => Some(EtmEvent::AhbInDone((id - 280) as u8)),
                    285..=289 => Some(EtmEvent::AhbInSucEof((id - 285) as u8)),
                    300..=304 => Some(EtmEvent::AhbOutDone((id - 300) as u8)),
                    305..=309 => Some(EtmEvent::AhbOutEof((id - 305) as u8)),
                    310..=314 => Some(EtmEvent::AhbOutTotalEof((id - 310) as u8)),
                    343..=345 => Some(EtmEvent::AxiInDone((id - 343) as u8)),
                    346..=348 => Some(EtmEvent::AxiInSucEof((id - 346) as u8)),
                    355..=357 => Some(EtmEvent::AxiOutDone((id - 355) as u8)),
                    358..=360 => Some(EtmEvent::AxiOutEof((id - 358) as u8)),
                    361..=363 => Some(EtmEvent::AxiOutTotalEof((id - 361) as u8)),
                    80..=247 => {
                        let r = id - 80;
                        let (group, k) = ((r / 42) as u8, (r % 42) as u8);
                        match k {
                            0..=2 => Some(EtmEvent::McpwmTimerStop { group, timer: k }),
                            3..=5 => Some(EtmEvent::McpwmTez { group, timer: k - 3 }),
                            6..=8 => Some(EtmEvent::McpwmTep { group, timer: k - 6 }),
                            9..=11 => Some(EtmEvent::McpwmTimerCmp { group, timer: k - 9, cmp: 0 }),
                            12..=14 => Some(EtmEvent::McpwmTimerCmp { group, timer: k - 12, cmp: 1 }),
                            15..=17 => Some(EtmEvent::McpwmCmp { group, oper: k - 15, cmp: 0 }),
                            18..=20 => Some(EtmEvent::McpwmCmp { group, oper: k - 18, cmp: 1 }),
                            _ => None,
                        }
                    }
                    _ => None,
                },
            },
        }
    }

    /// Decode a task id for this chip; None = no modelled target (including id 0).
    pub fn decode_task(&self, id: u16) -> Option<EtmTask> {
        match id {
            1..=8 => Some(EtmTask::GpioSet((id - 1) as u8)),
            9..=16 => Some(EtmTask::GpioClear((id - 9) as u8)),
            17..=24 => Some(EtmTask::GpioToggle((id - 17) as u8)),
            _ => match self.layout {
                EtmLayout::C6 => match id {
                    // TIMER{g}_TASK_CNT_{START,ALARM_START,CNT_STOP,RELOAD,CAP}_TIMER0 at
                    // 88/90/92/94/96 (g0), +1 (g1); only timer 0 (timer_ll.h [2][1]).
                    88 => Some(EtmTask::GptimerStart { group: 0, timer: 0 }),
                    89 => Some(EtmTask::GptimerStart { group: 1, timer: 0 }),
                    90 => Some(EtmTask::GptimerEnAlarm { group: 0, timer: 0 }),
                    91 => Some(EtmTask::GptimerEnAlarm { group: 1, timer: 0 }),
                    92 => Some(EtmTask::GptimerStop { group: 0, timer: 0 }),
                    93 => Some(EtmTask::GptimerStop { group: 1, timer: 0 }),
                    94 => Some(EtmTask::GptimerReload { group: 0, timer: 0 }),
                    95 => Some(EtmTask::GptimerReload { group: 1, timer: 0 }),
                    96 => Some(EtmTask::GptimerCapture { group: 0, timer: 0 }),
                    97 => Some(EtmTask::GptimerCapture { group: 1, timer: 0 }),
                    // MCPWM_TASK_CMPR{o}_{A,B}_UP (102 + o / 105 + o), TIMER{t}_SYN
                    // (109 + t), TIMER{t}_PERIOD_UP (112 + t).
                    102..=104 => Some(EtmTask::McpwmCmprUp { group: 0, oper: (id - 102) as u8, cmp: 0 }),
                    105..=107 => Some(EtmTask::McpwmCmprUp { group: 0, oper: (id - 105) as u8, cmp: 1 }),
                    // MCPWM_TASK_GEN_STOP (soc_etm_source.h:280; TASK_EN bit 6).
                    108 => Some(EtmTask::McpwmGenStop { group: 0 }),
                    109..=111 => Some(EtmTask::McpwmSync { group: 0, timer: (id - 109) as u8 }),
                    112..=114 => Some(EtmTask::McpwmPeriodUp { group: 0, timer: (id - 112) as u8 }),
                    // ADC_TASK_{SAMPLE0,SAMPLE1,START0,STOP0} (124..127).
                    124 => Some(EtmTask::AdcSample(0)),
                    125 => Some(EtmTask::AdcSample(1)),
                    126 => Some(EtmTask::AdcStart(0)),
                    127 => Some(EtmTask::AdcStop(0)),
                    // GDMA_TASK_{IN,OUT}_START_CH{c} (159..164). The P4 layout decodes no
                    // DMA tasks: its PDMA blocks are two other models and a bare LINK start
                    // there does not run a transfer in this emulator.
                    159..=161 => Some(EtmTask::GdmaInStart((id - 159) as u8)),
                    162..=164 => Some(EtmTask::GdmaOutStart((id - 162) as u8)),
                    _ => None,
                },
                EtmLayout::C5 => match id {
                    // TG{g}_TASK_CNT_{START,ALARM_START,STOP,RELOAD,CAP}_TIMER{t} at
                    // 81 + 10g + 5t (soc_etm_source.h task block; TG0 T0 at 81..85).
                    81..=100 => {
                        let r = id - 81;
                        let (group, timer) = ((r / 10) as u8, ((r % 10) / 5) as u8);
                        Some(match r % 5 {
                            0 => EtmTask::GptimerStart { group, timer },
                            1 => EtmTask::GptimerEnAlarm { group, timer },
                            2 => EtmTask::GptimerStop { group, timer },
                            3 => EtmTask::GptimerReload { group, timer },
                            _ => EtmTask::GptimerCapture { group, timer },
                        })
                    }
                    // MCPWM0_TASK_CMPR{o}_{A,B}_UP (101 + o / 104 + o), TIMER{t}_SYN
                    // (108 + t), TIMER{t}_PERIOD_UP (111 + t); GEN_STOP (107,
                    // soc_etm_source.h:259; TASK_EN bit 6).
                    101..=103 => Some(EtmTask::McpwmCmprUp { group: 0, oper: (id - 101) as u8, cmp: 0 }),
                    104..=106 => Some(EtmTask::McpwmCmprUp { group: 0, oper: (id - 104) as u8, cmp: 1 }),
                    107 => Some(EtmTask::McpwmGenStop { group: 0 }),
                    108..=110 => Some(EtmTask::McpwmSync { group: 0, timer: (id - 108) as u8 }),
                    111..=113 => Some(EtmTask::McpwmPeriodUp { group: 0, timer: (id - 111) as u8 }),
                    // ADC_TASK_{SAMPLE0,SAMPLE1,START0,STOP0} (123..126).
                    123 => Some(EtmTask::AdcSample(0)),
                    124 => Some(EtmTask::AdcSample(1)),
                    125 => Some(EtmTask::AdcStart(0)),
                    126 => Some(EtmTask::AdcStop(0)),
                    // GDMA_TASK_{IN,OUT}_START_CH{c} (143..148).
                    143..=145 => Some(EtmTask::GdmaInStart((id - 143) as u8)),
                    146..=148 => Some(EtmTask::GdmaOutStart((id - 146) as u8)),
                    _ => None,
                },
                EtmLayout::C61 => match id {
                    // TG{g}_TASK_CNT_{START,ALARM_START,STOP,RELOAD,CAP}_TIMER{t} at
                    // 81 + 10g + 5t (soc_etm_source.h:191-210; TG0 T0 at 81..85).
                    81..=100 => {
                        let r = id - 81;
                        let (group, timer) = ((r / 10) as u8, ((r % 10) / 5) as u8);
                        Some(match r % 5 {
                            0 => EtmTask::GptimerStart { group, timer },
                            1 => EtmTask::GptimerEnAlarm { group, timer },
                            2 => EtmTask::GptimerStop { group, timer },
                            3 => EtmTask::GptimerReload { group, timer },
                            _ => EtmTask::GptimerCapture { group, timer },
                        })
                    }
                    // ADC_TASK_{SAMPLE0,SAMPLE1,START0,STOP0} (101..104, :211-214).
                    101 => Some(EtmTask::AdcSample(0)),
                    102 => Some(EtmTask::AdcSample(1)),
                    103 => Some(EtmTask::AdcStart(0)),
                    104 => Some(EtmTask::AdcStop(0)),
                    // GDMA_TASK_{IN,OUT}_START_CH{c} (125..126 / 128..129, :233-236).
                    125..=126 => Some(EtmTask::GdmaInStart((id - 125) as u8)),
                    128..=129 => Some(EtmTask::GdmaOutStart((id - 128) as u8)),
                    // LEDC tasks (25..80) stay undecoded, as their events (above).
                    _ => None,
                },
                EtmLayout::P4 => match id {
                    // TG{g}_TASK_CNT_{START,ALARM_START,STOP,RELOAD,CAP}_TIMER{t}:
                    // g0 at 93 + 5*t, g1 at 103 + 5*t.
                    93..=112 => {
                        let r = id - 93;
                        let (group, timer) = ((r / 10) as u8, ((r % 10) / 5) as u8);
                        Some(match r % 5 {
                            0 => EtmTask::GptimerStart { group, timer },
                            1 => EtmTask::GptimerEnAlarm { group, timer },
                            2 => EtmTask::GptimerStop { group, timer },
                            3 => EtmTask::GptimerReload { group, timer },
                            _ => EtmTask::GptimerCapture { group, timer },
                        })
                    }
                    // MCPWM{g}_TASK_CMPR{o}_{A,B}_UP (113 + 22*g / 116 + 22*g),
                    // TIMER{t}_SYN (120 + 22*g), TIMER{t}_PERIOD_UP (123 + 22*g).
                    113..=115 => Some(EtmTask::McpwmCmprUp { group: 0, oper: (id - 113) as u8, cmp: 0 }),
                    116..=118 => Some(EtmTask::McpwmCmprUp { group: 0, oper: (id - 116) as u8, cmp: 1 }),
                    // MCPWM{g}_TASK_GEN_STOP (119 / 141, soc_etm_source.h:363/385).
                    119 => Some(EtmTask::McpwmGenStop { group: 0 }),
                    141 => Some(EtmTask::McpwmGenStop { group: 1 }),
                    120..=122 => Some(EtmTask::McpwmSync { group: 0, timer: (id - 120) as u8 }),
                    123..=125 => Some(EtmTask::McpwmPeriodUp { group: 0, timer: (id - 123) as u8 }),
                    135..=137 => Some(EtmTask::McpwmCmprUp { group: 1, oper: (id - 135) as u8, cmp: 0 }),
                    138..=140 => Some(EtmTask::McpwmCmprUp { group: 1, oper: (id - 138) as u8, cmp: 1 }),
                    142..=144 => Some(EtmTask::McpwmSync { group: 1, timer: (id - 142) as u8 }),
                    145..=147 => Some(EtmTask::McpwmPeriodUp { group: 1, timer: (id - 145) as u8 }),
                    // ADC_TASK_* (157..160) unmodelled: the P4 mounts no SAR ADC model.
                    _ => None,
                },
                EtmLayout::S31 => match id {
                    // TG{g}_TASK_CNT_{START,ALARM_START,CNT_STOP,RELOAD,CAP}_TIMER{t} at
                    // 161 + 10*g + 5*t (soc_etm_source.h:567-586).
                    161..=180 => {
                        let r = id - 161;
                        let (group, timer) = ((r / 10) as u8, ((r % 10) / 5) as u8);
                        Some(match r % 5 {
                            0 => EtmTask::GptimerStart { group, timer },
                            1 => EtmTask::GptimerEnAlarm { group, timer },
                            2 => EtmTask::GptimerStop { group, timer },
                            3 => EtmTask::GptimerReload { group, timer },
                            _ => EtmTask::GptimerCapture { group, timer },
                        })
                    }
                    // LEDC{g} tasks (wave 1 + wave-2 item 5): TIMER_RES_UPDATE
                    // 25..28 (:431-434), TIMER_CAP 37..40, SIG_OUT_DIS 41..48,
                    // OVF_CNT_RST 49..56,
                    // TIMER_RST 57..60 (:463), RESUME 61..64, PAUSE 65..68,
                    // GAMMA_RESTART 69..76, GAMMA_PAUSE 77..84, GAMMA_RESUME 85..92
                    // (g0, g1 at +68; soc_etm_source.h:431-566). DUTY_SCALE_UPDATE
                    // (29..36 / 97..104) restarts fading with the live GAMMA_RAM scale.
                    25..=28 => Some(EtmTask::LedcTimerResUpdate { group: 0, timer: (id - 25) as u8 }),
                    29..=36 => Some(EtmTask::LedcDutyScaleUp { group: 0, channel: (id - 29) as u8 }),
                    37..=40 => Some(EtmTask::LedcTimerCap { group: 0, timer: (id - 37) as u8 }),
                    41..=48 => Some(EtmTask::LedcSigOutDis { group: 0, channel: (id - 41) as u8 }),
                    49..=56 => Some(EtmTask::LedcOvfCntRst { group: 0, channel: (id - 49) as u8 }),
                    57..=60 => Some(EtmTask::LedcTimerRst { group: 0, timer: (id - 57) as u8 }),
                    61..=64 => Some(EtmTask::LedcTimerResume { group: 0, timer: (id - 61) as u8 }),
                    65..=68 => Some(EtmTask::LedcTimerPause { group: 0, timer: (id - 65) as u8 }),
                    69..=76 => Some(EtmTask::LedcGammaRestart { group: 0, channel: (id - 69) as u8 }),
                    77..=84 => Some(EtmTask::LedcGammaPause { group: 0, channel: (id - 77) as u8 }),
                    85..=92 => Some(EtmTask::LedcGammaResume { group: 0, channel: (id - 85) as u8 }),
                    93..=96 => Some(EtmTask::LedcTimerResUpdate { group: 1, timer: (id - 93) as u8 }),
                    97..=104 => Some(EtmTask::LedcDutyScaleUp { group: 1, channel: (id - 97) as u8 }),
                    105..=108 => Some(EtmTask::LedcTimerCap { group: 1, timer: (id - 105) as u8 }),
                    109..=116 => Some(EtmTask::LedcSigOutDis { group: 1, channel: (id - 109) as u8 }),
                    117..=124 => Some(EtmTask::LedcOvfCntRst { group: 1, channel: (id - 117) as u8 }),
                    125..=128 => Some(EtmTask::LedcTimerRst { group: 1, timer: (id - 125) as u8 }),
                    129..=132 => Some(EtmTask::LedcTimerResume { group: 1, timer: (id - 129) as u8 }),
                    133..=136 => Some(EtmTask::LedcTimerPause { group: 1, timer: (id - 133) as u8 }),
                    137..=144 => Some(EtmTask::LedcGammaRestart { group: 1, channel: (id - 137) as u8 }),
                    145..=152 => Some(EtmTask::LedcGammaPause { group: 1, channel: (id - 145) as u8 }),
                    153..=160 => Some(EtmTask::LedcGammaResume { group: 1, channel: (id - 153) as u8 }),
                    // PDMA start tasks (soc_etm_source.h:722-741) and SYSTIMER_TASK_CNT_UPD
                    // (:762-763). LP_PDMA_AHB/DMA2D start tasks stay unmodelled here.
                    316..=320 => Some(EtmTask::AhbInStart((id - 316) as u8)),
                    321..=325 => Some(EtmTask::AhbOutStart((id - 321) as u8)),
                    330..=332 => Some(EtmTask::AxiInStart((id - 330) as u8)),
                    333..=335 => Some(EtmTask::AxiOutStart((id - 333) as u8)),
                    356..=357 => Some(EtmTask::SystimerCntUpd((id - 356) as u8)),
                    // ADC_TASK_{SAMPLE,STOP}{1,2} (soc_etm_source.h:699-702); there are no
                    // ADC start tasks on this chip.
                    293 => Some(EtmTask::AdcSample(0)),
                    294 => Some(EtmTask::AdcSample(1)),
                    295 => Some(EtmTask::AdcStop(0)),
                    296 => Some(EtmTask::AdcStop(1)),
                    // MCPWM{g} task blocks of 28 ids from 181: CMPR_A_UP 0..2, CMPR_B_UP
                    // 3..5, GEN_STOP 6 (soc_etm_source.h:593 per group; TASK_EN
                    // bit 6 enable only — dispatch-side stop, see EtmTask), TIMER_SYN 7..9,
                    // TIMER_PERIOD_UP 10..12, TZ_OST 13..15, CLR_OST 16..18, CAP 19..21,
                    // TIMER_A_UP 22..24, TIMER_B_UP 25..27
                    // (soc_etm_source.h:587-761; CMPR0_A_UP :587, GEN_STOP :593).
                    181..=292 => {
                        let r = id - 181;
                        let (group, k) = ((r / 28) as u8, (r % 28) as u8);
                        match k {
                            0..=2 => Some(EtmTask::McpwmCmprUp { group, oper: k, cmp: 0 }),
                            3..=5 => Some(EtmTask::McpwmCmprUp { group, oper: k - 3, cmp: 1 }),
                            6 => Some(EtmTask::McpwmGenStop { group }),
                            7..=9 => Some(EtmTask::McpwmSync { group, timer: k - 7 }),
                            10..=12 => Some(EtmTask::McpwmPeriodUp { group, timer: k - 10 }),
                            13..=15 => Some(EtmTask::McpwmTzOst { group, oper: k - 13 }),
                            16..=18 => Some(EtmTask::McpwmClrOst { group, oper: k - 16 }),
                            19..=21 => Some(EtmTask::McpwmCap { group, channel: k - 19 }),
                            22..=24 => Some(EtmTask::McpwmTimerUp { group, timer: k - 22, cmp: 0 }),
                            25..=27 => Some(EtmTask::McpwmTimerUp { group, timer: k - 25, cmp: 1 }),
                            _ => None,
                        }
                    }
                    _ => None,
                },
            },
        }
    }

    fn maybe_warn(&mut self, ch: usize) {
        if !self.enabled(ch) || (self.evt[ch] == 0 && self.task[ch] == 0) { return; }
        if self.warned >> ch & 1 != 0 { return; }
        let (e, t) = (self.evt[ch], self.task[ch]);
        if self.decode_event(e).is_none() || self.decode_task(t).is_none() {
            self.warned |= 1 << ch;
            eprintln!("[etm] channel {ch} enabled with unmodelled event {e} / task {t}");
        }
    }
    fn set_enabled(&mut self, word: usize, bits: u32, on: bool) {
        for b in 0..32u32 {
            let ch = word * 32 + b as usize;
            if ch >= ETM_CHANNELS || bits >> b & 1 == 0 { continue; }
            let m = 1u64 << ch;
            if on { self.ena |= m; } else { self.ena &= !m; self.warned &= !m; }
            if on { self.maybe_warn(ch); }
        }
    }

    /// Tasks of every enabled channel wired to `event_id` (status bits marked on the P4),
    /// returned before any task runs so the caller can execute them against other devices
    /// without holding this device borrowed.
    pub fn take_tasks(&mut self, event_id: u16) -> ([u16; ETM_CHANNELS], usize) {
        let mut out = [0u16; ETM_CHANNELS];
        let mut n = 0usize;
        if self.layout != EtmLayout::C6 && event_id != 0 {
            self.evt_st[(event_id / 32) as usize] |= 1u32 << (event_id % 32);
        }
        for ch in 0..ETM_CHANNELS {
            if self.enabled(ch) && self.evt[ch] == event_id && self.task[ch] != 0 {
                if self.layout != EtmLayout::C6 {
                    let t = self.task[ch];
                    self.task_st[(t / 32) as usize] |= 1u32 << (t % 32);
                }
                out[n] = self.task[ch];
                n += 1;
            }
        }
        (out, n)
    }
}

impl Device for Etm {
    fn read(&mut self, off: u32) -> u32 {
        match off {
            0x00 => self.ena as u32,
            0x0c => (self.ena >> 32) as u32,
            0x04 | 0x08 | 0x10 | 0x14 => 0,                       // SET/CLR are write-only
            0x18..=0x1a4 => {
                let i = ((off - 0x18) / 8) as usize;
                if (off - 0x18).is_multiple_of(8) { self.evt[i] as u32 } else { self.task[i] as u32 }
            }
            _ if self.layout == EtmLayout::P4 => match off {
                0x1a8..=0x21f => {
                    let r = off - 0x1a8;
                    if r % 8 == 4 { 0 } else if r < 0x40 { self.evt_st[(r / 8) as usize] } else { self.task_st[((r - 0x40) / 8) as usize] }
                }
                0x224 => self.date,
                _ => self.ram.read(off),
            },
            _ if self.layout == EtmLayout::C5 => match off {
                // EVT_ST0..4 at +0x1a8 (5 words, CLR interleaved), TASK_ST0..4 at +0x1d0
                // (soc_etm_reg.h:2297/4525), CLK_EN +0x1f8 falls to storage, DATE +0x1fc.
                0x1a8..=0x1f7 => {
                    let r = off - 0x1a8;
                    if r % 8 == 4 { 0 } else if r < 0x28 { self.evt_st[(r / 8) as usize] } else { self.task_st[((r - 0x28) / 8) as usize] }
                }
                0x1fc => self.date,
                _ => self.ram.read(off),
            },
            _ if self.layout == EtmLayout::C61 => match off {
                // EVT_ST0..3 at +0x1a8 (4 words, CLR interleaved), TASK_ST0..4 at
                // +0x1c8 (soc_etm_reg.h:2597/4689), CLK_EN +0x1f0 falls to storage,
                // DATE +0x1f4.
                0x1a8..=0x1ef => {
                    let r = off - 0x1a8;
                    if r % 8 == 4 { 0 } else if r < 0x20 { self.evt_st[(r / 8) as usize] } else { self.task_st[((r - 0x20) / 8) as usize] }
                }
                0x1f4 => self.date,
                _ => self.ram.read(off),
            },
            _ if self.layout == EtmLayout::S31 => match off {
                // EVT_ST0..12 at +0x1a8 (13 words, CLR interleaved), TASK_ST0..11 at
                // +0x210 (12 words), CLK_EN +0x270 falls to storage, DATE +0x274.
                0x1a8..=0x26f => {
                    let r = off - 0x1a8;
                    if r % 8 == 4 { 0 } else if r < 0x68 { self.evt_st[(r / 8) as usize] } else { self.task_st[((r - 0x68) / 8) as usize] }
                }
                0x274 => self.date,
                _ => self.ram.read(off),
            },
            0x1a8 => self.ram.read(off),                          // C6 CLK_EN
            0x1ac => self.date,                                   // C6 DATE
            _ => self.ram.read(off),
        }
    }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect {
        match off {
            0x00 => { let removed = self.ena & !(v as u64); self.warned &= !removed; self.ena &= v as u64; self.set_enabled(0, v, true); }
            0x0c => { let removed = (self.ena >> 32) & !(v as u64); self.warned &= !(removed << 32); self.ena = (self.ena & 0xffff_ffff) | ((v as u64) << 32); self.set_enabled(1, v, true); }
            0x04 => self.set_enabled(0, v, true),
            0x08 => self.set_enabled(0, v, false),
            0x10 => self.set_enabled(1, v, true),
            0x14 => self.set_enabled(1, v, false),
            0x18..=0x1a4 => {
                let i = ((off - 0x18) / 8) as usize;
                // S31 id fields are 9 bits (soc_etm_reg.h CH49_EVT_ID [8:0]); the C61's
                // event fields are 7 bits ([6:0], :1398) with 8-bit task fields (:1410);
                // C6/P4/C5 keep 8.
                let is_evt = (off - 0x18).is_multiple_of(8);
                let value = (v & if self.layout == EtmLayout::S31 { 0x1ff } else if self.layout == EtmLayout::C61 && is_evt { 0x7f } else { 0xff }) as u16;
                if is_evt { self.evt[i] = value; } else { self.task[i] = value; }
                self.warned &= !(1u64 << i);
                self.maybe_warn(i);
            }
            _ if self.layout == EtmLayout::P4 && (0x1a8..=0x21f).contains(&off) && (off - 0x1a8) % 8 == 4 => {
                let r = off - 0x1a8;
                if r < 0x40 { self.evt_st[(r / 8) as usize] &= !v; } else { self.task_st[((r - 0x40) / 8) as usize] &= !v; }
            }
            _ if self.layout == EtmLayout::C5 && (0x1a8..=0x1f7).contains(&off) && (off - 0x1a8) % 8 == 4 => {
                let r = off - 0x1a8;
                if r < 0x28 { self.evt_st[(r / 8) as usize] &= !v; } else { self.task_st[((r - 0x28) / 8) as usize] &= !v; }
            }
            _ if self.layout == EtmLayout::C61 && (0x1a8..=0x1ef).contains(&off) && (off - 0x1a8) % 8 == 4 => {
                let r = off - 0x1a8;
                if r < 0x20 { self.evt_st[(r / 8) as usize] &= !v; } else { self.task_st[((r - 0x20) / 8) as usize] &= !v; }
            }
            _ if self.layout == EtmLayout::S31 && (0x1a8..=0x26f).contains(&off) && (off - 0x1a8) % 8 == 4 => {
                let r = off - 0x1a8;
                if r < 0x68 { self.evt_st[(r / 8) as usize] &= !v; } else { self.task_st[((r - 0x68) / 8) as usize] &= !v; }
            }
            0x1ac if self.layout == EtmLayout::C6 => self.date = v & 0x0fff_ffff,
            0x1fc if self.layout == EtmLayout::C5 => self.date = v & 0x0fff_ffff,
            0x224 if self.layout == EtmLayout::P4 => self.date = v & 0x0fff_ffff,
            0x274 if self.layout == EtmLayout::S31 => self.date = v & 0x0fff_ffff,
            0x1f4 if self.layout == EtmLayout::C61 => self.date = v & 0x0fff_ffff,
            _ => { self.ram.write(off, v); }
        }
        WriteEffect::NONE
    }
    fn debug(&mut self, on: bool) { self.dbg = on; }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn wire(e: &mut Etm, ch: usize, evt: u8, task: u8) {
        e.write(0x18 + 8 * ch as u32, evt as u32);
        e.write(0x18 + 8 * ch as u32 + 4, task as u32);
        if ch < 32 { e.write(0x04, 1 << ch); } else { e.write(0x10, 1 << (ch - 32)); }
    }

    #[test]
    fn channels_route_only_when_enabled() {
        let mut e = Etm::new(EtmLayout::C6);
        wire(&mut e, 0, 48, 18);
        let (tasks, n) = e.take_tasks(48);
        assert_eq!((n, tasks[0]), (1, 18));
        assert_eq!(e.take_tasks(49).1, 0);
        e.write(0x08, 1);
        assert_eq!(e.take_tasks(48).1, 0, "disabled channel is a no-op");
        e.write(0x04, 1);
        assert_eq!(e.take_tasks(48).1, 1);
        assert_eq!(e.read(0x00), 1);
        e.write(0x00, 0);
        assert_eq!(e.read(0x00), 0);
        wire(&mut e, 40, 48, 18);
        assert_eq!(e.read(0x0c), 1 << 8);
        assert_eq!(e.take_tasks(48).1, 1);
    }

    #[test]
    fn ids_read_back_and_date_defaults_match_headers() {
        let mut c6 = Etm::new(EtmLayout::C6);
        c6.write(0x18 + 8 * 49, 50);
        c6.write(0x18 + 8 * 49 + 4, 165);
        assert_eq!((c6.read(0x18 + 8 * 49), c6.read(0x1a4)), (50, 165));
        assert_eq!(c6.read(0x1ac), 35_664_018);
        let mut p4 = Etm::new(EtmLayout::P4);
        assert_eq!(p4.read(0x224), 36_712_497);
    }

    #[test]
    fn p4_status_registers_track_and_clear() {
        let mut e = Etm::new(EtmLayout::P4);
        wire(&mut e, 1, 53, 93);
        let _ = e.take_tasks(53);
        assert_eq!(e.read(0x1b0) & (1 << 21), 1 << 21, "evt 53 in EVT_ST1");
        assert_eq!(e.read(0x1f8) & (1 << 29), 1 << 29, "task 93 in TASK_ST2");
        e.write(0x1b4, 1 << 21);
        assert_eq!(e.read(0x1b0), 0);
        e.write(0x1fc, 1 << 29);
        assert_eq!(e.read(0x1f8), 0);
    }

    #[test]
    fn decode_c6_and_p4_timers_differ_as_in_headers() {
        let c6 = Etm::new(EtmLayout::C6);
        assert_eq!(c6.decode_event(48), Some(EtmEvent::GptimerAlarm { group: 0, timer: 0 }));
        assert_eq!(c6.decode_event(49), Some(EtmEvent::GptimerAlarm { group: 1, timer: 0 }));
        assert_eq!(c6.decode_event(53), None);
        assert_eq!(c6.decode_task(88), Some(EtmTask::GptimerStart { group: 0, timer: 0 }));
        assert_eq!(c6.decode_task(97), Some(EtmTask::GptimerCapture { group: 1, timer: 0 }));
        assert_eq!(c6.decode_task(108), Some(EtmTask::McpwmGenStop { group: 0 }), "C6 GEN_STOP (soc_etm_source.h:280)");
        assert_eq!(c6.decode_event(89), Some(EtmEvent::AdcAboveThresh(0)), "C6 EQ_ABOVE_THRESH0 (:96)");
        assert_eq!(c6.decode_event(90), Some(EtmEvent::AdcAboveThresh(1)));
        assert_eq!(c6.decode_event(91), Some(EtmEvent::AdcBelowThresh(0)));
        assert_eq!(c6.decode_event(92), Some(EtmEvent::AdcBelowThresh(1)));
        assert_eq!(c6.decode_event(88), None, "CONV_CMPLT stays undecoded: no ADC done counter on C6");
        assert_eq!(c6.decode_task(159), Some(EtmTask::GdmaInStart(0)));
        assert_eq!(c6.decode_task(124), Some(EtmTask::AdcSample(0)));
        let p4 = Etm::new(EtmLayout::P4);
        assert_eq!(p4.decode_event(54), Some(EtmEvent::GptimerAlarm { group: 0, timer: 1 }));
        assert_eq!(p4.decode_event(56), Some(EtmEvent::GptimerAlarm { group: 1, timer: 1 }));
        assert_eq!(p4.decode_task(93), Some(EtmTask::GptimerStart { group: 0, timer: 0 }));
        assert_eq!(p4.decode_task(112), Some(EtmTask::GptimerCapture { group: 1, timer: 1 }));
        assert_eq!(p4.decode_task(157), None, "P4 ADC tasks have no ADC model here");
        assert_eq!(p4.decode_event(25), None);
        assert_eq!(p4.decode_event(63), Some(EtmEvent::McpwmTez { group: 0, timer: 0 }));
        assert_eq!(p4.decode_event(99), Some(EtmEvent::McpwmTez { group: 1, timer: 0 }));
        assert_eq!(p4.decode_task(119), Some(EtmTask::McpwmGenStop { group: 0 }), "P4 GEN_STOP g0 (soc_etm_source.h:363)");
        assert_eq!(p4.decode_task(141), Some(EtmTask::McpwmGenStop { group: 1 }), "P4 GEN_STOP g1 (:385)");
    }

    /// GDMA completion events (IDF v5.5.4 soc_etm_source.h): C6/H2 IN_DONE 138..140,
    /// IN_SUC_EOF 141..143, OUT_DONE 150..152, OUT_EOF 153..155, OUT_TOTAL_EOF 156..158
    /// (:145-165); C5 the same families at 117..122 / 129..137 (:125-145). The FIFO
    /// empty/full ids stay undecoded: the GDMA model has no counters for them.
    #[test]
    fn gdma_done_family_decodes_on_c6_and_c5() {
        let c6 = Etm::new(EtmLayout::C6);
        assert_eq!(c6.decode_event(138), Some(EtmEvent::GdmaInDone(0)));
        assert_eq!(c6.decode_event(140), Some(EtmEvent::GdmaInDone(2)));
        assert_eq!(c6.decode_event(141), Some(EtmEvent::GdmaInSucEof(0)));
        assert_eq!(c6.decode_event(143), Some(EtmEvent::GdmaInSucEof(2)));
        assert_eq!(c6.decode_event(144), None, "IN_FIFO_EMPTY has no counter");
        assert_eq!(c6.decode_event(150), Some(EtmEvent::GdmaOutDone(0)));
        assert_eq!(c6.decode_event(152), Some(EtmEvent::GdmaOutDone(2)));
        assert_eq!(c6.decode_event(153), Some(EtmEvent::GdmaOutEof(0)));
        assert_eq!(c6.decode_event(156), Some(EtmEvent::GdmaOutTotalEof(0)));
        assert_eq!(c6.decode_event(158), Some(EtmEvent::GdmaOutTotalEof(2)));
        assert_eq!(c6.decode_event(159), None, "OUT_FIFO_EMPTY has no counter");
        let c5 = Etm::new(EtmLayout::C5);
        assert_eq!(c5.decode_event(117), Some(EtmEvent::GdmaInDone(0)));
        assert_eq!(c5.decode_event(119), Some(EtmEvent::GdmaInDone(2)));
        assert_eq!(c5.decode_event(120), Some(EtmEvent::GdmaInSucEof(0)));
        assert_eq!(c5.decode_event(129), Some(EtmEvent::GdmaOutDone(0)));
        assert_eq!(c5.decode_event(131), Some(EtmEvent::GdmaOutDone(2)));
        assert_eq!(c5.decode_event(132), Some(EtmEvent::GdmaOutEof(0)));
        assert_eq!(c5.decode_event(135), Some(EtmEvent::GdmaOutTotalEof(0)));
        assert_eq!(c5.decode_event(137), Some(EtmEvent::GdmaOutTotalEof(2)));
        assert_eq!(c5.decode_event(138), None, "OUT_FIFO_EMPTY has no counter");
    }

    #[test]
    fn c5_ids_status_and_date_match_headers() {
        // IDF v5.5.4 esp32c5 soc_etm_source.h: ZERO_DET 25/26 (:33-34), TG alarms 47..50
        // (:55-58), systimer 51..53 (:59-61), MCPWM0 TEZ 57 / TEP 60 / OP0 TEA 63 / TEB 66;
        // tasks TG0 T0 start/stop/cap 81/83/85, MCPWM cmpr/sync/period 101/108/111,
        // ADC 123..126, GDMA starts 143/146.
        let mut e = Etm::new(EtmLayout::C5);
        assert_eq!(e.decode_event(25), Some(EtmEvent::AnaCmprPos(0)));
        assert_eq!(e.decode_event(26), Some(EtmEvent::AnaCmprNeg(0)));
        assert_eq!(e.decode_event(47), Some(EtmEvent::GptimerAlarm { group: 0, timer: 0 }));
        assert_eq!(e.decode_event(48), Some(EtmEvent::GptimerAlarm { group: 0, timer: 1 }));
        assert_eq!(e.decode_event(49), Some(EtmEvent::GptimerAlarm { group: 1, timer: 0 }));
        assert_eq!(e.decode_event(50), Some(EtmEvent::GptimerAlarm { group: 1, timer: 1 }));
        assert_eq!(e.decode_event(51), Some(EtmEvent::SystimerCmp(0)));
        assert_eq!(e.decode_event(53), Some(EtmEvent::SystimerCmp(2)));
        assert_eq!(e.decode_event(54), None, "MCPWM TIMER_STOP has no counter in the shared up-counting model");
        assert_eq!(e.decode_event(57), Some(EtmEvent::McpwmTez { group: 0, timer: 0 }));
        assert_eq!(e.decode_event(60), Some(EtmEvent::McpwmTep { group: 0, timer: 0 }));
        assert_eq!(e.decode_event(63), Some(EtmEvent::McpwmCmp { group: 0, oper: 0, cmp: 0 }));
        assert_eq!(e.decode_event(66), Some(EtmEvent::McpwmCmp { group: 0, oper: 0, cmp: 1 }));
        assert_eq!(e.decode_task(81), Some(EtmTask::GptimerStart { group: 0, timer: 0 }));
        assert_eq!(e.decode_task(83), Some(EtmTask::GptimerStop { group: 0, timer: 0 }));
        assert_eq!(e.decode_task(85), Some(EtmTask::GptimerCapture { group: 0, timer: 0 }));
        assert_eq!(e.decode_task(86), Some(EtmTask::GptimerStart { group: 0, timer: 1 }));
        assert_eq!(e.decode_task(91), Some(EtmTask::GptimerStart { group: 1, timer: 0 }));
        assert_eq!(e.decode_task(100), Some(EtmTask::GptimerCapture { group: 1, timer: 1 }));
        assert_eq!(e.decode_task(101), Some(EtmTask::McpwmCmprUp { group: 0, oper: 0, cmp: 0 }));
        assert_eq!(e.decode_task(107), Some(EtmTask::McpwmGenStop { group: 0 }), "MCPWM GEN_STOP (soc_etm_source.h:259)");
        assert_eq!(e.decode_task(108), Some(EtmTask::McpwmSync { group: 0, timer: 0 }));
        assert_eq!(e.decode_task(111), Some(EtmTask::McpwmPeriodUp { group: 0, timer: 0 }));
        assert_eq!(e.decode_task(123), Some(EtmTask::AdcSample(0)));
        assert_eq!(e.decode_task(125), Some(EtmTask::AdcStart(0)));
        assert_eq!(e.decode_event(91), Some(EtmEvent::AdcAboveThresh(0)), "C5 EQ_ABOVE_THRESH0 (:99)");
        assert_eq!(e.decode_event(94), Some(EtmEvent::AdcBelowThresh(1)), "C5 EQ_BELOW_THRESH1 (:102)");
        assert_eq!(e.decode_task(143), Some(EtmTask::GdmaInStart(0)));
        assert_eq!(e.decode_task(146), Some(EtmTask::GdmaOutStart(0)));
        // Status words + DATE (soc_etm_reg.h: EVT_ST0 +0x1a8, TASK_ST0 +0x1d0, DATE +0x1fc
        // default 36770433 :6857): evt 47 in EVT_ST1 bit 15, task 85 in TASK_ST2 bit 21.
        assert_eq!(e.read(0x1fc), 36_770_433);
        wire(&mut e, 1, 47, 85);
        let _ = e.take_tasks(47);
        assert_eq!(e.read(0x1b0) & (1 << 15), 1 << 15, "evt 47 in EVT_ST1");
        assert_eq!(e.read(0x1e0) & (1 << 21), 1 << 21, "task 85 in TASK_ST2");
        e.write(0x1b4, 1 << 15);
        assert_eq!(e.read(0x1b0), 0);
        e.write(0x1e4, 1 << 21);
        assert_eq!(e.read(0x1e0), 0);
    }

    #[test]
    fn c61_ids_status_and_date_match_headers() {
        // IDF v5.5.4 esp32c61 soc_etm_source.h: TG alarms 49..52 (:57-60), systimer
        // 53..55 (:61-63), ADC thresholds 57..60 (:65-68); tasks TG 81..100
        // (:191-210), ADC 101..104 (:211-214), GDMA starts 125/126/128/129 (:233-236).
        let mut e = Etm::new(EtmLayout::C61);
        assert_eq!(e.read(0x1f4), 36_737_361, "C61 DATE default (soc_etm_reg.h:7112)");
        assert_eq!(e.decode_event(49), Some(EtmEvent::GptimerAlarm { group: 0, timer: 0 }));
        assert_eq!(e.decode_event(52), Some(EtmEvent::GptimerAlarm { group: 1, timer: 1 }));
        assert_eq!(e.decode_event(53), Some(EtmEvent::SystimerCmp(0)));
        assert_eq!(e.decode_event(55), Some(EtmEvent::SystimerCmp(2)));
        assert_eq!(e.decode_event(48), None, "48 is LEDC_EVT_TIMER3_CMP on C61 (:56), unmodelled here");
        assert_eq!(e.decode_event(57), Some(EtmEvent::AdcAboveThresh(0)), "C61 EQ_ABOVE_THRESH0 (:65)");
        assert_eq!(e.decode_event(60), Some(EtmEvent::AdcBelowThresh(1)));
        assert_eq!(e.decode_event(61), None, "61 is ADC_EVT_RESULT_DONE0 on C61 (:69), not C6 MCPWM TEZ");
        assert_eq!(e.decode_task(81), Some(EtmTask::GptimerStart { group: 0, timer: 0 }));
        assert_eq!(e.decode_task(85), Some(EtmTask::GptimerCapture { group: 0, timer: 0 }));
        assert_eq!(e.decode_task(86), Some(EtmTask::GptimerStart { group: 0, timer: 1 }));
        assert_eq!(e.decode_task(91), Some(EtmTask::GptimerStart { group: 1, timer: 0 }));
        assert_eq!(e.decode_task(100), Some(EtmTask::GptimerCapture { group: 1, timer: 1 }));
        assert_eq!(e.decode_task(101), Some(EtmTask::AdcSample(0)));
        assert_eq!(e.decode_task(104), Some(EtmTask::AdcStop(0)));
        assert_eq!(e.decode_task(125), Some(EtmTask::GdmaInStart(0)));
        assert_eq!(e.decode_task(129), Some(EtmTask::GdmaOutStart(1)));
        assert_eq!(e.decode_task(127), None, "no GDMA task 127 in the C61 header (:233-236 gap)");
        // Status words + DATE (soc_etm_reg.h: EVT_ST1 +0x1b0, TASK_ST2 +0x1d8):
        // evt 49 in EVT_ST1 bit 17, task 81 in TASK_ST2 bit 17.
        wire(&mut e, 1, 49, 81);
        let _ = e.take_tasks(49);
        assert_eq!(e.read(0x1b0) & (1 << 17), 1 << 17, "evt 49 in EVT_ST1");
        assert_eq!(e.read(0x1d8) & (1 << 17), 1 << 17, "task 81 in TASK_ST2");
        e.write(0x1b4, 1 << 17);
        assert_eq!(e.read(0x1b0), 0);
        e.write(0x1dc, 1 << 17);
        assert_eq!(e.read(0x1d8), 0);
        // Event ids mask to 7 bits on the C61 (soc_etm_reg.h CH0_EVT_ID [6:0] :1398);
        // task ids keep 8 bits (:1410).
        let mut m = Etm::new(EtmLayout::C61);
        m.write(0x18, 200);
        m.write(0x1c, 200);
        assert_eq!((m.read(0x18), m.read(0x1c)), (200 & 0x7f, 200), "C61 evt 7 bits, task 8 bits");
    }

    #[test]
    fn s31_layout_decode_date_and_status_words() {
        let mut e = Etm::new(EtmLayout::S31);
        assert_eq!(e.read(0x274), 38_801_984, "S31 DATE default (soc_etm_reg.h:16453)");
        assert_eq!(e.decode_event(73), Some(EtmEvent::GptimerAlarm { group: 0, timer: 0 }));
        assert_eq!(e.decode_event(76), Some(EtmEvent::GptimerAlarm { group: 1, timer: 1 }));
        assert_eq!(e.decode_event(77), Some(EtmEvent::SystimerCmp(0)));
        assert_eq!(e.decode_event(79), Some(EtmEvent::SystimerCmp(2)));
        assert_eq!(e.decode_event(48), Some(EtmEvent::LedcTimerCmp { group: 0, timer: 3 }), "C6 alarm id 48 is LEDC0 TIMER3_CMP on S31");
        assert_eq!(e.decode_task(161), Some(EtmTask::GptimerStart { group: 0, timer: 0 }));
        assert_eq!(e.decode_task(165), Some(EtmTask::GptimerCapture { group: 0, timer: 0 }));
        assert_eq!(e.decode_task(176), Some(EtmTask::GptimerStart { group: 1, timer: 1 }));
        assert_eq!(e.decode_task(180), Some(EtmTask::GptimerCapture { group: 1, timer: 1 }));
        assert_eq!(e.decode_task(88), Some(EtmTask::LedcGammaResume { group: 0, channel: 3 }), "C6 timer task id 88 is LEDC GAMMA_RESUME on S31");
        // MCPWM0..3 events (soc_etm_source.h:88-247) and tasks (:587-700): TEZ/TEP and
        // operator compares and (wave 2) STOP/timer-compare events decode.
        assert_eq!(e.decode_event(83), Some(EtmEvent::McpwmTez { group: 0, timer: 0 }));
        assert_eq!(e.decode_event(88), Some(EtmEvent::McpwmTep { group: 0, timer: 2 }));
        assert_eq!(e.decode_event(95), Some(EtmEvent::McpwmCmp { group: 0, oper: 0, cmp: 0 }));
        assert_eq!(e.decode_event(98), Some(EtmEvent::McpwmCmp { group: 0, oper: 0, cmp: 1 }));
        assert_eq!(e.decode_event(209), Some(EtmEvent::McpwmTez { group: 3, timer: 0 }));
        assert_eq!(e.decode_event(221), Some(EtmEvent::McpwmCmp { group: 3, oper: 0, cmp: 0 }));
        assert_eq!(e.decode_event(80), Some(EtmEvent::McpwmTimerStop { group: 0, timer: 0 }));
        assert_eq!(e.decode_event(89), Some(EtmEvent::McpwmTimerCmp { group: 0, timer: 0, cmp: 0 }));
        assert_eq!(e.decode_event(92), Some(EtmEvent::McpwmTimerCmp { group: 0, timer: 0, cmp: 1 }));
        assert_eq!(e.decode_event(122), Some(EtmEvent::McpwmTimerStop { group: 1, timer: 0 }));
        assert_eq!(e.decode_task(181), Some(EtmTask::McpwmCmprUp { group: 0, oper: 0, cmp: 0 }));
        assert_eq!(e.decode_task(184), Some(EtmTask::McpwmCmprUp { group: 0, oper: 0, cmp: 1 }));
        assert_eq!(e.decode_task(188), Some(EtmTask::McpwmSync { group: 0, timer: 0 }));
        assert_eq!(e.decode_task(191), Some(EtmTask::McpwmPeriodUp { group: 0, timer: 0 }));
        assert_eq!(e.decode_task(265), Some(EtmTask::McpwmCmprUp { group: 3, oper: 0, cmp: 0 }));
        assert_eq!(e.decode_task(272), Some(EtmTask::McpwmSync { group: 3, timer: 0 }));
        assert_eq!(e.decode_task(187), Some(EtmTask::McpwmGenStop { group: 0 }), "MCPWM GEN_STOP (soc_etm_source.h:593)");
        assert_eq!(e.decode_task(243), Some(EtmTask::McpwmGenStop { group: 2 }));
        assert_eq!(e.decode_task(194), Some(EtmTask::McpwmTzOst { group: 0, oper: 0 }));
        assert_eq!(e.decode_task(197), Some(EtmTask::McpwmClrOst { group: 0, oper: 0 }));
        assert_eq!(e.decode_task(200), Some(EtmTask::McpwmCap { group: 0, channel: 0 }));
        assert_eq!(e.decode_task(203), Some(EtmTask::McpwmTimerUp { group: 0, timer: 0, cmp: 0 }));
        assert_eq!(e.decode_task(206), Some(EtmTask::McpwmTimerUp { group: 0, timer: 0, cmp: 1 }));
        // LEDC duty-end/overflow events and timer tasks (soc_etm_source.h:33/:57,
        // :431/:463/:531); wave-2 item 5 adds RES_UPDATE/CAP/SIG_OUT_DIS/OVF_RST/GAMMA.
        assert_eq!(e.decode_event(25), Some(EtmEvent::LedcDutyEnd { group: 0, channel: 0 }));
        assert_eq!(e.decode_event(49), Some(EtmEvent::LedcDutyEnd { group: 1, channel: 0 }));
        assert_eq!(e.decode_event(33), Some(EtmEvent::LedcOvfPls { group: 0, channel: 0 }));
        assert_eq!(e.decode_event(42), Some(EtmEvent::LedcTimeOvf { group: 0, timer: 1 }));
        assert_eq!(e.decode_event(46), Some(EtmEvent::LedcTimerCmp { group: 0, timer: 1 }));
        assert_eq!(e.decode_event(57), Some(EtmEvent::LedcOvfPls { group: 1, channel: 0 }));
        assert_eq!(e.decode_event(69), Some(EtmEvent::LedcTimerCmp { group: 1, timer: 0 }));
        assert_eq!(e.decode_task(57), Some(EtmTask::LedcTimerRst { group: 0, timer: 0 }));
        assert_eq!(e.decode_task(62), Some(EtmTask::LedcTimerResume { group: 0, timer: 1 }));
        assert_eq!(e.decode_task(66), Some(EtmTask::LedcTimerPause { group: 0, timer: 1 }));
        assert_eq!(e.decode_task(133), Some(EtmTask::LedcTimerPause { group: 1, timer: 0 }));
        assert_eq!(e.decode_task(25), Some(EtmTask::LedcTimerResUpdate { group: 0, timer: 0 }));
        assert_eq!(e.decode_task(29), Some(EtmTask::LedcDutyScaleUp { group: 0, channel: 0 }), "LEDC DUTY_SCALE_UPDATE (soc_etm_source.h:435)");
        assert_eq!(e.decode_task(97), Some(EtmTask::LedcDutyScaleUp { group: 1, channel: 0 }));
        assert_eq!(e.decode_task(37), Some(EtmTask::LedcTimerCap { group: 0, timer: 0 }));
        assert_eq!(e.decode_task(41), Some(EtmTask::LedcSigOutDis { group: 0, channel: 0 }));
        assert_eq!(e.decode_task(49), Some(EtmTask::LedcOvfCntRst { group: 0, channel: 0 }));
        assert_eq!(e.decode_task(69), Some(EtmTask::LedcGammaRestart { group: 0, channel: 0 }));
        assert_eq!(e.decode_task(78), Some(EtmTask::LedcGammaPause { group: 0, channel: 1 }));
        assert_eq!(e.decode_task(93), Some(EtmTask::LedcTimerResUpdate { group: 1, timer: 0 }));
        assert_eq!(e.decode_task(153), Some(EtmTask::LedcGammaResume { group: 1, channel: 0 }));
        // PDMA AHB/AXI done-family events and start tasks (soc_etm_source.h:288/:351,
        // :722/:736) plus SYSTIMER CNT_UPD (:762); FIFO events stay unmodelled.
        assert_eq!(e.decode_event(280), Some(EtmEvent::AhbInDone(0)));
        assert_eq!(e.decode_event(310), Some(EtmEvent::AhbOutTotalEof(0)));
        assert_eq!(e.decode_event(343), Some(EtmEvent::AxiInDone(0)));
        assert_eq!(e.decode_event(361), Some(EtmEvent::AxiOutTotalEof(0)));
        assert_eq!(e.decode_event(290), None, "PDMA FIFO-empty events have no counter");
        assert_eq!(e.decode_task(316), Some(EtmTask::AhbInStart(0)));
        assert_eq!(e.decode_task(321), Some(EtmTask::AhbOutStart(0)));
        assert_eq!(e.decode_task(333), Some(EtmTask::AxiOutStart(0)));
        assert_eq!(e.decode_task(356), Some(EtmTask::SystimerCntUpd(0)));
        assert_eq!(e.decode_task(357), Some(EtmTask::SystimerCntUpd(1)));
        // SARADC done events and sample/stop tasks (soc_etm_source.h:262/:699).
        assert_eq!(e.decode_event(254), Some(EtmEvent::AdcDone(0)));
        assert_eq!(e.decode_event(255), Some(EtmEvent::AdcDone(1)));
        assert_eq!(e.decode_event(248), None, "ADC threshold events are unmodelled: CHANNEL encoding unsourced");
        assert_eq!(e.decode_event(252), Some(EtmEvent::AdcStart(0)));
        assert_eq!(e.decode_event(253), Some(EtmEvent::AdcStart(1)));
        assert_eq!(e.decode_task(293), Some(EtmTask::AdcSample(0)));
        assert_eq!(e.decode_task(296), Some(EtmTask::AdcStop(1)));
        // EVT_ST2 (0x1a8 + 16) tracks event 73 (word 2, bit 9); TASK_ST0 tracks task 17.
        wire(&mut e, 2, 73, 17);
        let _ = e.take_tasks(73);
        assert_eq!(e.read(0x1b8) & (1 << 9), 1 << 9, "evt 73 in EVT_ST2");
        assert_eq!(e.read(0x210) & (1 << 17), 1 << 17, "task 17 in TASK_ST0");
        e.write(0x1bc, 1 << 9);
        assert_eq!(e.read(0x1b8), 0, "EVT_ST2_CLR clears");
        e.write(0x214, 1 << 17);
        assert_eq!(e.read(0x210), 0, "TASK_ST0_CLR clears");
        // 9-bit ids survive storage on S31 (soc_etm_reg.h CH49_EVT_ID [8:0]) but not on C6.
        e.write(0x18 + 8 * 4, 355);
        e.write(0x18 + 8 * 4 + 4, 356);
        assert_eq!((e.read(0x18 + 8 * 4), e.read(0x18 + 8 * 4 + 4)), (355, 356));
        let mut c6 = Etm::new(EtmLayout::C6);
        c6.write(0x18 + 8 * 4, 355);
        assert_eq!(c6.read(0x18 + 8 * 4), 355 & 0xff, "C6 id fields are 8 bits");
    }

    #[test]
    fn unmodelled_channel_warns_once_and_rearms_on_disable() {
        let mut e = Etm::new(EtmLayout::C6);
        wire(&mut e, 3, 25, 17);
        assert_eq!(e.warned >> 3 & 1, 1);
        e.write(0x08, 1 << 3);
        assert_eq!(e.warned >> 3 & 1, 0);
        e.write(0x04, 1 << 3);
        assert_eq!(e.warned >> 3 & 1, 1);
        let mut ok = Etm::new(EtmLayout::C6);
        wire(&mut ok, 3, 48, 17);
        assert_eq!(ok.warned, 0, "modelled channel stays quiet");
    }
}
