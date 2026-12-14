# P4 I2C0 master timeout (sweep-5) — already fixed by the I2C0 mount; regression test added

Base: esp32sim `md` d4dfa6d7 (worktree branch `agent/p4-gaps`). No engine
change. Sweep-5 evidence was at pin f09555bf, which predates the I2C0 mount
in a6324889 ("attach board I2C devices on all modelled buses (C5/H2/P4)"):
P4 I2C0 at 0x500C4000 (source 44, PERI_CLK_CTRL10 clock sync in
`pre_access`) mounted as board bus 1, I2C1 (0x500C5000, source 45) as bus 0.
At that pin Wire0/I2C0 had no controller at all, hence the guest timeout
(`P4_I2C_WIRE0:5`); Wire1/I2C1 passed.

## Verification (current md)

New register-level regression test `esp32p4/tests/i2c_master_p4.rs` drives
both HP controllers on the mounted `SocBus` exactly as IDF v5.5.4
`i2c_master` does (hal/esp32p4/include/hal/i2c_ll.h):

- bus-clock gate HP_SYS_CLKRST SOC_CLK_CTRL2 (I2C0 bit 12 / I2C1 bit 13,
  hp_sys_clkrst_reg.h:690-703);
- function-clock enable + divider in PERI_CLK_CTRL10/11 (I2C0 SRC_SEL bit 0,
  CLK_EN bit 1, DIV_NUM [9:2] :1379-1413; I2C1 SRC_SEL/CLK_EN bits 26/27 in
  CTRL10, DIV_NUM in CTRL11 :1414-1453), numerator/denominator 0 as
  `i2c_ll_master_set_bus_timing` writes;
- reset pulse HP_RST_EN1 (RST_EN_I2C1 bit 21 / RST_EN_I2C0 bit 22,
  :3441-3454; `i2c_ll_reset_register`);
- IO_MUX FUN_IE sync on GPIO7/GPIO8 (Arduino P4 SDA=7/SCL=8);
- CTR MS_MODE + FSM_RST, FIFO resets, bus timing, INT_ENA
  (TRANS_COMPLETE|NACK|END_DETECT), then FIFO + command list
  RSTART/WRITE/STOP/END for a register write (0x68 reg 0x10 = 0xA5) and
  RSTART/WRITE/RSTART/READ/STOP/END for readback, TRANS_START, tick to
  TRANS_COMPLETE within budget, no NACK, BUS_BUSY clear, INT_ST and
  `source_status` bit 44/45 asserted.

The P4 `i2c_reg.h` map is the S3 map minus `I2C_CLK_CONF` (the clock lives
in HP_SYS_CLKRST, already repacked by `pre_access`); no other divergence
affects the master FSM. Both ports complete:

```
running 2 tests
test p4_i2c1_master_write_and_readback_like_idf ... ok
test p4_i2c0_master_write_and_readback_like_idf ... ok
test result: ok. 2 passed; 0 failed
```

Command (JOBS=2, shared target dir):
`cargo test -p esp32p4 --test i2c_master_p4`

## Consequence for the sweep lane

No engine fix outstanding for I2C0. Browser re-proof of guest
Wire0/I2C0 happens at the next repin past a6324889 (the runner already
documents the P4 board-bus0→I2C1 / bus1→I2C0 inversion). Limits: this is a
controller-register test against a Reg8Device slave, not a guest firmware
boot; pin-level routing is not modelled for unpinned devices (the IO_MUX
writes above are ceremony matching the IDF sequence).
