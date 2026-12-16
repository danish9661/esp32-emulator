// ESP32-C61 core-peripheral IDF fixture (not Arduino): one app that
// boots to guest main on the engine and touches UART echo, GPIO
// toggle+readback, ADC one-shot, temperature (bare + IDF driver),
// I2C master probe, SPI master transfer and LEDC, printing one token
// per stage verbatim. Every stage continues on error (no abort): the
// native-boot contract is reaching C61_CORE_DONE; FE cells split
// stages later. Arduino core ships no esp32c61-libs tool package, so
// FE Arduino compiles for C61 fail at the bootloader link; this
// IDF v5.5.4 fixture bypasses that blocker with a full merged image.
//
// Pin map (IDF v5.5.4 soc/esp32c61 headers): UART0 native TX11/RX10
// (console, soc/uart_pins.h:15-16); ADC1 CH0 = GPIO1
// (soc/adc_channel.h:8-9); SPI2 native CLK6/MOSI7/MISO2/CS8
// (soc/spi_pins.h, GPSPI2 block). Free GPIOs chosen off flash
// (14,15,16,17,19,20,21), strap (3,4,8,9) and used sets: GPIO22
// toggle, UART1 TX26/RX27, I2C SCL12/SDA13, LEDC GPIO24.
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"
#include "driver/gpio.h"
#include "driver/i2c_master.h"
#include "driver/ledc.h"
#include "driver/spi_master.h"
#include "driver/temperature_sensor.h"
#include "driver/uart.h"
#include "esp_adc/adc_oneshot.h"
#include "esp_err.h"
#include "sdkconfig.h"

#define PIN_GPIO_OUT 22
#define PIN_UART1_TX 26
#define PIN_UART1_RX 27
#define PIN_I2C_SCL 12
#define PIN_I2C_SDA 13
#define PIN_LEDC 24
#define I2C_ADDR_DS3231 0x68

static void stage_uart_echo(void)
{
    const uart_config_t cfg = {
        .baud_rate = 115200,
        .data_bits = UART_DATA_8_BITS,
        .parity = UART_PARITY_DISABLE,
        .stop_bits = UART_STOP_BITS_1,
        .flow_ctrl = UART_HW_FLOWCTRL_DISABLE,
        .rx_flow_ctrl_thresh = 0,
        .source_clk = UART_SCLK_DEFAULT,
    };
    esp_err_t err = uart_driver_install(UART_NUM_1, 256, 256, 0, NULL, 0);
    printf("C61_UART1_INSTALL err=0x%" PRIx32 "\n", (uint32_t)err);
    if (err != ESP_OK) {
        return;
    }
    err = uart_param_config(UART_NUM_1, &cfg);
    printf("C61_UART1_PARAM err=0x%" PRIx32 "\n", (uint32_t)err);
    err = uart_set_pin(UART_NUM_1, PIN_UART1_TX, PIN_UART1_RX, UART_PIN_NO_CHANGE, UART_PIN_NO_CHANGE);
    printf("C61_UART1_SETPIN err=0x%" PRIx32 " tx=%d rx=%d\n", (uint32_t)err, PIN_UART1_TX, PIN_UART1_RX);
    const char *line = "C61-ECHO-LINE\n";
    int nw = uart_write_bytes(UART_NUM_1, line, strlen(line));
    printf("C61_UART1_WRITE n=%d\n", nw);
    uint8_t buf[32] = {0};
    int nr = uart_read_bytes(UART_NUM_1, buf, sizeof(buf) - 1, pdMS_TO_TICKS(200));
    printf("C61_UART1_ECHO read=%d data=%s\n", nr, nr > 0 ? (char *)buf : "(none)");
    fflush(stdout);
}

static void stage_gpio(void)
{
    gpio_config_t cfg = {
        .pin_bit_mask = 1ULL << PIN_GPIO_OUT,
        .mode = GPIO_MODE_OUTPUT,
        .pull_up_en = GPIO_PULLUP_DISABLE,
        .pull_down_en = GPIO_PULLDOWN_DISABLE,
        .intr_type = GPIO_INTR_DISABLE,
    };
    esp_err_t err = gpio_config(&cfg);
    printf("C61_GPIO_CFG err=0x%" PRIx32 " pin=%d\n", (uint32_t)err, PIN_GPIO_OUT);
    for (int level = 0; level <= 1; level++) {
        err = gpio_set_level(PIN_GPIO_OUT, level);
        int rb_set = gpio_get_level(PIN_GPIO_OUT);
        printf("C61_GPIO_SET level=%d err=0x%" PRIx32 " readback=%d\n",
               level, (uint32_t)err, rb_set);
        fflush(stdout);
    }
}

static void stage_adc(void)
{
    adc_oneshot_unit_handle_t adc1 = NULL;
    const adc_oneshot_unit_init_cfg_t unit_cfg = {
        .unit_id = ADC_UNIT_1,
        .clk_src = ADC_DIGI_CLK_SRC_DEFAULT,
        .ulp_mode = ADC_ULP_MODE_DISABLE,
    };
    esp_err_t err = adc_oneshot_new_unit(&unit_cfg, &adc1);
    printf("C61_ADC_UNIT err=0x%" PRIx32 "\n", (uint32_t)err);
    if (err != ESP_OK) {
        return;
    }
    const adc_oneshot_chan_cfg_t chan_cfg = {
        .bitwidth = ADC_BITWIDTH_DEFAULT,
        .atten = ADC_ATTEN_DB_12,
    };
    err = adc_oneshot_config_channel(adc1, ADC_CHANNEL_0, &chan_cfg);
    printf("C61_ADC_CHAN err=0x%" PRIx32 " unit=1 chan=0 gpio=1\n", (uint32_t)err);
    for (int i = 0; i < 3; i++) {
        int raw = -1;
        esp_err_t rerr = adc_oneshot_read(adc1, ADC_CHANNEL_0, &raw);
        printf("C61_ADC_READ i=%d err=0x%" PRIx32 " raw=%d\n", i, (uint32_t)rerr, raw);
        fflush(stdout);
    }
    err = adc_oneshot_del_unit(adc1);
    printf("C61_ADC_DEL err=0x%" PRIx32 "\n", (uint32_t)err);
    fflush(stdout);
}

// Bare TSENS decode at the C61 APB SARADC block (IDF v5.5.4
// soc/esp32c61/register/soc/apb_saradc_reg.h:736): CTRL at
// DR_REG_SARADC_BASE 0x6000E000 + 0x58, TSENS_OUT [7:0] RO,
// TSENS_CLK_DIV [21:14] default 6, TSENS_PU bit22. This is the C61
// address (NOT the S31 standalone TSENS at 0x20818000). Transfer
// (hal/esp32c61/temperature_sensor_ll.h:37-39): celsius =
// 0.4386*raw - 27.88*offset - 20.52; bare decode uses offset 0.
static void stage_temp(void)
{
    volatile uint32_t *const ctrl_reg = (volatile uint32_t *)(0x6000e000u + 0x58u);
    printf("C61_TSENS_CTRL_INIT=0x%08" PRIx32 "\n", *ctrl_reg);
    *ctrl_reg = (6u << 14) | (1u << 22); // CLK_DIV 6 (reset default), PU
    uint32_t ctrl = 0;
    int polls = 0;
    for (polls = 1; polls <= 1000; polls++) {
        ctrl = *ctrl_reg;
        if (ctrl & (1u << 8)) { // READY (engine asserts when PU set)
            break;
        }
    }
    uint32_t raw = ctrl & 0xffu;
    int32_t milli = (int32_t)(((int64_t)raw * 4386 - 205200) / 10);
    printf("C61_TSENS_RAW raw=%" PRIu32 " ready=%" PRIu32 " ctrl=0x%08" PRIx32 " polls=%d\n",
           raw, (ctrl >> 8) & 1u, ctrl, polls);
    printf("C61_TSENS_C milli=%" PRId32 "\n", milli);
    fflush(stdout);

    // IDF driver path (SOC_TEMP_SENSOR_SUPPORTED=1 on esp32c61,
    // soc_caps.h:31; esp_driver_tsens ships the c61 HAL).
    temperature_sensor_config_t cfg = TEMPERATURE_SENSOR_CONFIG_DEFAULT(-40, 125);
    temperature_sensor_handle_t tsens = NULL;
    esp_err_t err = temperature_sensor_install(&cfg, &tsens);
    printf("C61_TEMP_IDF_INSTALL err=0x%" PRIx32 "\n", (uint32_t)err);
    fflush(stdout);
    if (err == ESP_OK) {
        err = temperature_sensor_enable(tsens);
        printf("C61_TEMP_IDF_ENABLE err=0x%" PRIx32 "\n", (uint32_t)err);
        if (err == ESP_OK) {
            for (int i = 0; i < 2; i++) {
                float celsius = 0.0f;
                esp_err_t gerr = temperature_sensor_get_celsius(tsens, &celsius);
                printf("C61_TEMP_IDF i=%d err=0x%" PRIx32 " milli=%d\n",
                       i, (uint32_t)gerr, (int)(celsius * 1000.0f));
                fflush(stdout);
            }
        }
        err = temperature_sensor_disable(tsens);
        printf("C61_TEMP_IDF_DISABLE err=0x%" PRIx32 "\n", (uint32_t)err);
        err = temperature_sensor_uninstall(tsens);
        printf("C61_TEMP_IDF_UNINSTALL err=0x%" PRIx32 "\n", (uint32_t)err);
        fflush(stdout);
    }
}

static void stage_i2c(void)
{
    i2c_master_bus_config_t bus_cfg = {
        .i2c_port = I2C_NUM_0,
        .sda_io_num = PIN_I2C_SDA,
        .scl_io_num = PIN_I2C_SCL,
        .clk_source = I2C_CLK_SRC_DEFAULT,
        .glitch_ignore_cnt = 7,
        .flags.enable_internal_pullup = true,
    };
    i2c_master_bus_handle_t bus = NULL;
    esp_err_t err = i2c_new_master_bus(&bus_cfg, &bus);
    printf("C61_I2C_BUS err=0x%" PRIx32 " scl=%d sda=%d\n", (uint32_t)err, PIN_I2C_SCL, PIN_I2C_SDA);
    if (err != ESP_OK) {
        return;
    }
    err = i2c_master_probe(bus, I2C_ADDR_DS3231, 100);
    printf("C61_I2C_PROBE addr=0x%02x err=0x%" PRIx32 "\n", I2C_ADDR_DS3231, (uint32_t)err);
    fflush(stdout);

    i2c_device_config_t dev_cfg = {
        .dev_addr_length = I2C_ADDR_BIT_LEN_7,
        .device_address = I2C_ADDR_DS3231,
        .scl_speed_hz = 100000,
    };
    i2c_master_dev_handle_t dev = NULL;
    err = i2c_master_bus_add_device(bus, &dev_cfg, &dev);
    printf("C61_I2C_DEV err=0x%" PRIx32 "\n", (uint32_t)err);
    if (err == ESP_OK) {
        uint8_t reg = 0x00; // DS3231 seconds register
        uint8_t data[3] = {0, 0, 0};
        esp_err_t terr = i2c_master_transmit_receive(dev, &reg, 1, data, sizeof(data), 100);
        printf("C61_I2C_XFER err=0x%" PRIx32 " data=%02x %02x %02x\n",
               (uint32_t)terr, data[0], data[1], data[2]);
        fflush(stdout);
        i2c_master_bus_rm_device(dev);
    }
    err = i2c_del_master_bus(bus);
    printf("C61_I2C_DEL err=0x%" PRIx32 "\n", (uint32_t)err);
    fflush(stdout);
}

static void stage_spi(void)
{
    spi_bus_config_t bus_cfg = {
        .mosi_io_num = 7,
        .miso_io_num = 2,
        .sclk_io_num = 6,
        .quadwp_io_num = -1,
        .quadhd_io_num = -1,
        .max_transfer_sz = 64,
        .flags = 0,
    };
    // CPU (polling) transfers only: the C61 GDMA is v2 on silicon but the
    // engine models the cloned v1 channel set, so a DMA-armed transfer may
    // never complete there; spi_device_polling_transmit exercises the same
    // GPSPI2 registers through the CMD/USR path the engine completes.
    esp_err_t err = spi_bus_initialize(SPI2_HOST, &bus_cfg, SPI_DMA_DISABLED);
    printf("C61_SPI_BUS err=0x%" PRIx32 " host=2 clk=6 mosi=7 miso=2\n", (uint32_t)err);
    if (err != ESP_OK) {
        return;
    }
    spi_device_interface_config_t dev_cfg = {
        .clock_speed_hz = 1000000,
        .mode = 0,
        .spics_io_num = 8,
        .queue_size = 1,
        .pre_cb = NULL,
        .post_cb = NULL,
    };
    spi_device_handle_t dev = NULL;
    err = spi_bus_add_device(SPI2_HOST, &dev_cfg, &dev);
    printf("C61_SPI_DEV err=0x%" PRIx32 " cs=8\n", (uint32_t)err);
    if (err == ESP_OK) {
        uint8_t tx[4] = {0xA5, 0x5A, 0xC3, 0x3C};
        uint8_t rx[4] = {0, 0, 0, 0};
        spi_transaction_t t = {
            .flags = 0,
            .cmd = 0,
            .addr = 0,
            .length = sizeof(tx) * 8,
            .rxlength = 0,
            .tx_buffer = tx,
            .rx_buffer = rx,
        };
        esp_err_t terr = spi_device_polling_transmit(dev, &t);
        printf("C61_SPI_XFER err=0x%" PRIx32 " tx=a55ac33c rx=%02x%02x%02x%02x\n",
               (uint32_t)terr, rx[0], rx[1], rx[2], rx[3]);
        fflush(stdout);
        spi_bus_remove_device(dev);
    }
    err = spi_bus_free(SPI2_HOST);
    printf("C61_SPI_FREE err=0x%" PRIx32 "\n", (uint32_t)err);
    fflush(stdout);
}

static void stage_ledc(void)
{
    ledc_timer_config_t tc = {
        .speed_mode = LEDC_LOW_SPEED_MODE,
        .duty_resolution = LEDC_TIMER_10_BIT,
        .timer_num = LEDC_TIMER_0,
        .freq_hz = 5000,
        .clk_cfg = LEDC_AUTO_CLK,
    };
    esp_err_t err = ledc_timer_config(&tc);
    printf("C61_LEDC_TIMER err=0x%" PRIx32 " get_freq=%" PRIu32 "\n",
           (uint32_t)err, (uint32_t)ledc_get_freq(LEDC_LOW_SPEED_MODE, LEDC_TIMER_0));
    ledc_channel_config_t cc = {
        .gpio_num = PIN_LEDC,
        .speed_mode = LEDC_LOW_SPEED_MODE,
        .channel = LEDC_CHANNEL_0,
        .intr_type = LEDC_INTR_DISABLE,
        .timer_sel = LEDC_TIMER_0,
        .duty = 0,
        .hpoint = 0,
    };
    err = ledc_channel_config(&cc);
    printf("C61_LEDC_CH err=0x%" PRIx32 " gpio=%d\n", (uint32_t)err, PIN_LEDC);
    err = ledc_set_duty(LEDC_LOW_SPEED_MODE, LEDC_CHANNEL_0, 512);
    printf("C61_LEDC_SETDUTY err=0x%" PRIx32 " duty=512\n", (uint32_t)err);
    err = ledc_update_duty(LEDC_LOW_SPEED_MODE, LEDC_CHANNEL_0);
    printf("C61_LEDC_UPDATE err=0x%" PRIx32 " freq_now=%" PRIu32 "\n",
           (uint32_t)err, (uint32_t)ledc_get_freq(LEDC_LOW_SPEED_MODE, LEDC_TIMER_0));
    fflush(stdout);
}

void app_main(void)
{
    printf("C61_APP_START\n");
    fflush(stdout);

    stage_uart_echo();
    stage_gpio();
    stage_adc();
    stage_temp();
    stage_i2c();
    stage_spi();
    stage_ledc();

    printf("C61_CORE_DONE\n");
    fflush(stdout);
    for (;;) {
        vTaskDelay(pdMS_TO_TICKS(1000));
    }
}
