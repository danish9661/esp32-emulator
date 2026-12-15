// ESP32-S31 LEDC stimulus (FIXEDBIN): IDF ledc driver, 5 kHz / 10-bit,
// channel 0 duty 512, plus register readbacks and a computed-frequency proof.
// LEDC0 base 0x20392000 (ledc_reg.h): CH0_CONF0 +0x00, CH0_DUTY +0x08,
// CH0_DUTY_R +0x10 (readback of duty in effect, duty<<4), TIMER0_CONF +0xa0
// (DUTY_RES [4:0], CLK_DIV [22:5] with 8 fraction bits, PAUSE bit23, RST
// bit24), TIMER0_CNT +0xa4. Engine pwm_output snapshot (host side) computes
// freq = src_hz*256/clk_div/2^res from the same registers.
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"
#include "driver/ledc.h"
#include "esp_err.h"

static volatile uint32_t *const LEDC0 = (volatile uint32_t *)0x20392000u;
#define R(off) LEDC0[(off) / 4]

#define PWM_GPIO 10
#define PWM_FREQ_HZ 5000
#define PWM_DUTY 512 // of 1023 (10-bit)

void app_main(void)
{
    ledc_timer_config_t tc = {
        .speed_mode = LEDC_LOW_SPEED_MODE,
        .duty_resolution = LEDC_TIMER_10_BIT,
        .timer_num = LEDC_TIMER_0,
        .freq_hz = PWM_FREQ_HZ,
        .clk_cfg = LEDC_AUTO_CLK,
    };
    esp_err_t err = ledc_timer_config(&tc);
    printf("LEDC_TIMER_CFG err=0x%" PRIx32 " get_freq=%" PRIu32 "\n", (uint32_t)err, (uint32_t)ledc_get_freq(LEDC_LOW_SPEED_MODE, LEDC_TIMER_0));

    ledc_channel_config_t cc = {
        .gpio_num = PWM_GPIO,
        .speed_mode = LEDC_LOW_SPEED_MODE,
        .channel = LEDC_CHANNEL_0,
        .intr_type = LEDC_INTR_DISABLE,
        .timer_sel = LEDC_TIMER_0,
        .duty = 0,
        .hpoint = 0,
    };
    err = ledc_channel_config(&cc);
    printf("LEDC_CH_CFG err=0x%" PRIx32 "\n", (uint32_t)err);

    err = ledc_set_duty(LEDC_LOW_SPEED_MODE, LEDC_CHANNEL_0, PWM_DUTY);
    printf("LEDC_SET_DUTY err=0x%" PRIx32 "\n", (uint32_t)err);
    err = ledc_update_duty(LEDC_LOW_SPEED_MODE, LEDC_CHANNEL_0);
    printf("LEDC_UPDATE_DUTY err=0x%" PRIx32 "\n", (uint32_t)err);
    vTaskDelay(pdMS_TO_TICKS(50));

    uint32_t tconf = R(0xa0);
    uint32_t res = tconf & 0x1f;
    uint32_t divq = (tconf >> 5) & 0x3ffffu; // CLK_DIV with 8 fraction bits
    printf("LEDC_TIMER0_CONF=0x%08" PRIx32 " res=%" PRIu32 " clk_div_q8=%" PRIu32 " pause=%" PRIu32 "\n",
           tconf, res, divq, (tconf >> 23) & 1u);
    printf("LEDC_TIMER0_CNT_A=0x%08" PRIx32 "\n", R(0xa4));
    vTaskDelay(pdMS_TO_TICKS(20));
    printf("LEDC_TIMER0_CNT_B=0x%08" PRIx32 "\n", R(0xa4));
    printf("LEDC_CH0_CONF0=0x%08" PRIx32 " CONF1=0x%08" PRIx32 " DUTY=0x%08" PRIx32 " DUTY_R=0x%08" PRIx32 "\n",
           R(0x00), R(0x0c), R(0x08), R(0x10));
    printf("LEDC_INT_RAW=0x%08" PRIx32 "\n", R(0xc0));

    uint32_t duty_r = R(0x10);
    int ok = ((duty_r >> 4) == PWM_DUTY) && (res == 10);
    printf(ok ? "LEDC_DONE\n" : "LEDC_BAD\n");
    fflush(stdout);
    for (;;) vTaskDelay(pdMS_TO_TICKS(1000));
}
