//! Boards around the ESP32-H21. The SoC model emits generic events (GPIO edges, RMT symbol
//! streams, SPI bytes); a `BoardModel` interprets them as the devices wired to the pins. One file
//! per board.
//!
//! **Deferred:** the two named boards are the H2 boards renamed (see `H21-DELTA.md`);
//! their pin wiring is not sourced for any real H21 board and they are bare-module
//! stand-ins until one is defined.
//!
//! - `WaveshareH21Lcd147` — Waveshare-lcd147 stand-in: an ST7789 172×320 panel on SPI2, a
//!   WS2812 on GPIO 8 (RMT), a BOOT button on GPIO 9 and a TF card slot on the same SPI bus
//!   (not modelled)
//! - `XiaoEsp32H21` — XIAO stand-in: a low-active user LED on GPIO 15, the BOOT
//!   button on GPIO 9 and the RF switch on GPIO 3 and GPIO 14
//! - `NoBoard` — a bare module: nothing on the pins (any ESP32-H21 firmware, console only)
pub use esp_soc::board::{Board, BoardEdge, BoardModel, NoBoard, VirtualCycle};

pub mod waveshare_lcd147;
pub mod xiao;

pub use waveshare_lcd147::{
    lcd_visible, WaveshareH21Lcd147, LCD_COL_OFFSET, LCD_VISIBLE_COLS, PIN_BOOT, PIN_LCD_BL, PIN_LCD_CS, PIN_LCD_DC,
    PIN_LCD_RST, PIN_LED,
};
pub use xiao::XiaoEsp32H21;

/// Board by name: `none` (a bare module), `waveshare-h21-lcd147` or `xiao-esp32h21`.
pub fn make_board(name: &str) -> Option<Board> {
    match name {
        "none" | "bare" => Some(Box::new(NoBoard)),
        "waveshare-h21-lcd147" | "h21-lcd147" | "lcd147" => Some(Box::new(WaveshareH21Lcd147::new())),
        "xiao-esp32h21" | "xiao-h21" | "xiao" => Some(Box::new(XiaoEsp32H21::new())),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_h2_boards_are_named_and_the_others_are_not() {
        for name in ["none", "bare", "waveshare-h21-lcd147", "h21-lcd147", "lcd147", "xiao-esp32h21", "xiao-h21", "xiao"] {
            assert!(super::make_board(name).is_some(), "{name}");
        }
        for name in ["atech14", "waveshare-lcd4b", "ttgo-tdisplay", "waveshare-cam"] {
            assert!(super::make_board(name).is_none(), "{name}");
        }
    }
}
