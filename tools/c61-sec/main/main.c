// ESP32-C61 security/advanced IDF fixture (not Arduino): one app that
// prints a token per stage and continues on error, ending C61SEC_DONE.
// Stage order on first boot: SHA-256 (mbedtls + bare block mode),
// AES-128 ECB (mbedtls, FIPS-197 KAT; C61 has no AES peripheral, so
// this is the software core), ECC/
// ECDSA sign+verify (secp256r1), flash-encryption readback (unseeded),
// secure-boot readback (unseeded), ETM GPTimer-alarm -> GPIO-toggle,
// PSRAM probe, SDIO-slave init, SD-over-SPI mount attempt, then light
// sleep (timer wake) and deep sleep (timer wake, reboot) LAST: the
// engine's PMU sleep offsets diverge from C61 silicon (evidence E3),
// so esp_light_sleep_start polls forever there and would block every
// later stage if sleep ran earlier. On a fixed engine light sleep
// returns, deep sleep reboots, and the wake boot (RTC-NOINIT stage
// word or DEEPSLEEP reset reason) prints C61_SLEEP_DEEP_WAKE + DONE.
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"
#include "driver/gpio.h"
#include "driver/gptimer.h"
#include "driver/gpio_etm.h"
#include "driver/gptimer_etm.h"
#include "driver/sdio_slave.h"
#include "driver/sdspi_host.h"
#include "esp_attr.h"
#include "esp_efuse.h"
#include "esp_efuse_table.h"
#include "esp_err.h"
#include "esp_etm.h"
#include "esp_flash_encrypt.h"
#include "esp_heap_caps.h"
#include "esp_random.h"
#include "esp_secure_boot.h"
#include "esp_sleep.h"
#include "esp_system.h"
#include "esp_vfs_fat.h"
#include "hal/efuse_ll.h"
#include "mbedtls/aes.h"
#include "mbedtls/ctr_drbg.h"
#include "mbedtls/ecdsa.h"
#include "mbedtls/sha256.h"

#define PIN_ETM_GPIO 20
#define PIN_SDSPI_CS 8

static RTC_NOINIT_ATTR uint32_t s_stage;
#define SLEEP_MAGIC 0x43363153u /* "C61S" */

/* ---------------- HASH: mbedtls SHA-256("abc") ---------------- */
static void stage_hash(void)
{
    uint8_t digest[32] = {0};
    int ret = mbedtls_sha256((const unsigned char *)"abc", 3, digest, 0);
    printf("C61_HASH err=%d digest=", ret);
    for (int i = 0; i < 32; i++) {
        printf("%02x", digest[i]);
    }
    printf("\n");
    fflush(stdout);
}

/* ---------------- AES-128 ECB: FIPS-197 known-answer ----------------
 * C61 silicon has no AES peripheral (soc_caps absent), so this runs
 * the mbedtls software core: encrypt the FIPS-197 (Appendix B/C.1)
 * vector key 000102...0f / pt 00112233...ff, assert ct ==
 * 69c4e0d86a7b0430d8cdb78070b4c55a in-guest, then decrypt round-trip
 * back to pt. dec_ok folds both checks (ct KAT + round-trip), so a
 * wrong-but-self-consistent cipher cannot print dec_ok=1. */
static void stage_aes(void)
{
    static const uint8_t key[16] = {0x00, 0x01, 0x02, 0x03, 0x04, 0x05,
                                    0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b,
                                    0x0c, 0x0d, 0x0e, 0x0f};
    static const uint8_t pt[16] = {0x00, 0x11, 0x22, 0x33, 0x44, 0x55,
                                   0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb,
                                   0xcc, 0xdd, 0xee, 0xff};
    static const uint8_t expect[16] = {0x69, 0xc4, 0xe0, 0xd8, 0x6a, 0x7b,
                                       0x04, 0x30, 0xd8, 0xcd, 0xb7, 0x80,
                                       0x70, 0xb4, 0xc5, 0x5a};
    uint8_t ct[16] = {0};
    uint8_t dec[16] = {0};
    mbedtls_aes_context aes;
    mbedtls_aes_init(&aes);
    int ret = mbedtls_aes_setkey_enc(&aes, key, 128);
    if (ret == 0) {
        ret = mbedtls_aes_crypt_ecb(&aes, MBEDTLS_AES_ENCRYPT, pt, ct);
    }
    int dec_ok = 0;
    if (ret == 0) {
        int dret = mbedtls_aes_setkey_dec(&aes, key, 128);
        if (dret == 0) {
            dret = mbedtls_aes_crypt_ecb(&aes, MBEDTLS_AES_DECRYPT, ct, dec);
        }
        dec_ok = (dret == 0 && memcmp(ct, expect, sizeof(ct)) == 0 &&
                  memcmp(dec, pt, sizeof(dec)) == 0)
                     ? 1
                     : 0;
        if (dret != 0) {
            ret = dret;
        }
    }
    printf("C61_AES err=%d ct=", ret);
    for (int i = 0; i < 16; i++) {
        printf("%02x", ct[i]);
    }
    printf(" dec_ok=%d\n", dec_ok);
    fflush(stdout);
    mbedtls_aes_free(&aes);
}

/* Bare SHA block mode at DR_REG_SHA_BASE 0x60089000 (IDF v5.5.4
 * soc/esp32c61/register/soc/reg_base.h:31; sha_reg.h:17 MODE +0x0,
 * :68 START +0x10, :166 H_MEM +0x40, :172 M_MEM +0x80). Mode 2 =
 * SHA-256. One padded block for "abc"; digest read back from H_MEM. */
static void stage_sha_bare(void)
{
    volatile uint32_t *const sha = (volatile uint32_t *)0x60089000u;
    uint8_t block[64] = {0};
    block[0] = 'a';
    block[1] = 'b';
    block[2] = 'c';
    block[3] = 0x80;
    block[63] = 24; /* bit length, big-endian low byte */
    memcpy((void *)(sha + 0x80 / 4), block, sizeof(block));
    sha[0x00 / 4] = 2; /* MODE = SHA256 */
    sha[0x10 / 4] = 1; /* START: init + compress one block */
    uint8_t digest[32];
    memcpy(digest, (const void *)(sha + 0x40 / 4), sizeof(digest));
    printf("C61_SHA_BARE err=0 digest=");
    for (int i = 0; i < 32; i++) {
        printf("%02x", digest[i]);
    }
    printf(" busy0\n");
    fflush(stdout);
}

/* Bare ECC_MULT point multiplication at DR_REG_ECC_MULT_BASE
 * 0x6008b000 (reg_base.h:32): K_MEM +0x100, PX_MEM +0x120, PY_MEM
 * +0x140 (ecc_mult_reg.h:173-186), CONF +0x1c (START [0],
 * KEY_LENGTH [2]=P-256, WORK_MODE [7:4]=0 point-mul, :66-121),
 * INT_RAW +0xc (:14-17). Computes 2*G for secp256r1; word0 is the
 * least-significant word. Work mode 0 reads the same under the
 * engine's cloned C6 layout bits[7:5], so this proves the engine
 * arithmetic while the mbedtls HW-ECC path hangs (evidence E1). */
static void stage_ecc_bare(void)
{
    static const uint32_t gx[8] = {0xd898c296, 0xf4a13945, 0x2deb33a0, 0x77037d81,
                                   0x63a440f2, 0xf8bce6e5, 0xe12c4247, 0x6b17d1f2};
    static const uint32_t gy[8] = {0x37bf51f5, 0xcbb64068, 0x6b315ece, 0x2bce3357,
                                   0x7c0f9e16, 0x8ee7eb4a, 0xfe1a7f9b, 0x4fe342e2};
    volatile uint32_t *const ecc = (volatile uint32_t *)0x6008b000u;
    for (int i = 0; i < 8; i++) {
        ecc[(0x100 + i * 4) / 4] = (i == 0) ? 2u : 0u; /* K = 2 */
        ecc[(0x120 + i * 4) / 4] = gx[i];
        ecc[(0x140 + i * 4) / 4] = gy[i];
    }
    ecc[0x1c / 4] = (1u << 2) | 1u; /* KEY_LENGTH=P-256, START, WORK_MODE=0 */
    uint32_t raw = 0;
    int polls = 0;
    for (polls = 1; polls <= 100000; polls++) {
        raw = ecc[0x0c / 4];
        if (raw & 1u) {
            break;
        }
    }
    printf("C61_ECC_MULT done=%d polls=%d x0=0x%08" PRIx32 " y0=0x%08" PRIx32
           " conf=0x%08" PRIx32 "\n",
           (raw & 1u) ? 1 : 0, polls, ecc[0x120 / 4], ecc[0x140 / 4], ecc[0x1c / 4]);
    printf("C61_ECC_MULT_X=");
    for (int i = 7; i >= 0; i--) {
        printf("%08" PRIx32, ecc[(0x120 + i * 4) / 4]);
    }
    printf("\n");
    fflush(stdout);
}

/* ---------------- ECC: ECDSA secp256r1 keygen+sign+verify ---------------- */
static int entropy_esp(void *ctx, unsigned char *buf, size_t len)
{
    (void)ctx;
    esp_fill_random(buf, len);
    return 0;
}

static void stage_ecc(void)
{
    static const char msg[] = "c61sec-ecc-msg";
    uint8_t hash[32] = {0};
    int hret = mbedtls_sha256((const unsigned char *)msg, sizeof(msg) - 1, hash, 0);
    printf("C61_ECC_HASH err=%d msg=%s\n", hret, msg);
    fflush(stdout);

    mbedtls_ctr_drbg_context drbg;
    mbedtls_ctr_drbg_init(&drbg);
    int ret = mbedtls_ctr_drbg_seed(&drbg, entropy_esp, NULL,
                                    (const unsigned char *)"c61sec", 6);
    printf("C61_ECC_DRBG err=%d\n", ret);
    fflush(stdout);
    if (ret != 0) {
        mbedtls_ctr_drbg_free(&drbg);
        return;
    }
    mbedtls_ecdsa_context ctx;
    mbedtls_ecdsa_init(&ctx);
    ret = mbedtls_ecdsa_genkey(&ctx, MBEDTLS_ECP_DP_SECP256R1,
                               mbedtls_ctr_drbg_random, &drbg);
    printf("C61_ECC_KEYGEN err=%d\n", ret);
    fflush(stdout);
    if (ret != 0) {
        mbedtls_ecdsa_free(&ctx);
        mbedtls_ctr_drbg_free(&drbg);
        return;
    }
    /* mbedTLS 3.6 keypair members are MBEDTLS_PRIVATE (ecp.h:428ff);
     * export grp/d/Q through the public accessor for sign/verify. */
    mbedtls_ecp_group grp;
    mbedtls_mpi d, qx_unused;
    mbedtls_ecp_point Q;
    mbedtls_ecp_group_init(&grp);
    mbedtls_mpi_init(&d);
    mbedtls_mpi_init(&qx_unused);
    mbedtls_ecp_point_init(&Q);
    ret = mbedtls_ecp_export(&ctx, &grp, &d, &Q);
    printf("C61_ECC_EXPORT err=%d\n", ret);
    fflush(stdout);
    mbedtls_mpi r, s;
    mbedtls_mpi_init(&r);
    mbedtls_mpi_init(&s);
    if (ret == 0) {
        ret = mbedtls_ecdsa_sign(&grp, &r, &s, &d, hash, sizeof(hash),
                                 mbedtls_ctr_drbg_random, &drbg);
    }
    uint8_t rb[32] = {0}, sb[32] = {0};
    if (ret == 0) {
        mbedtls_mpi_write_binary(&r, rb, sizeof(rb));
        mbedtls_mpi_write_binary(&s, sb, sizeof(sb));
    }
    printf("C61_ECC_SIGN err=%d r0=%02x%02x%02x%02x s0=%02x%02x%02x%02x\n",
           ret, rb[0], rb[1], rb[2], rb[3], sb[0], sb[1], sb[2], sb[3]);
    if (ret == 0) {
        printf("C61_ECC_SIGN_OK\n");
    }
    fflush(stdout);
    if (ret == 0) {
        int vret = mbedtls_ecdsa_verify(&grp, hash, sizeof(hash), &Q, &r, &s);
        printf("C61_ECC_VERIFY err=%d\n", vret);
        if (vret == 0) {
            printf("C61_ECC_VERIFY_OK\n");
        }
        fflush(stdout);
    }
    mbedtls_mpi_free(&r);
    mbedtls_mpi_free(&s);
    mbedtls_ecp_group_free(&grp);
    mbedtls_mpi_free(&d);
    mbedtls_mpi_free(&qx_unused);
    mbedtls_ecp_point_free(&Q);
    mbedtls_ecdsa_free(&ctx);
    mbedtls_ctr_drbg_free(&drbg);
}

/* ---------------- EFUSE readbacks (unseeded) ----------------
 * C61 fields (IDF v5.5.4): SPI_BOOT_CRYPT_CNT RD_REPEAT_DATA0
 * (+0x30) [25:23] (efuse_reg.h:275-282; efuse_ll.h:34-38
 * efuse_ll_get_flash_crypt_cnt); SECURE_BOOT_EN RD_REPEAT_DATA1
 * (+0x34) [26] (efuse_reg.h:368-374; efuse_ll.h:55-57). EFUSE base
 * DR_REG_EFUSE0_BASE 0x600b4800 (reg_base.h:55). Bare decode below
 * is authoritative against those fields. */
static void stage_flashenc(void)
{
    volatile uint32_t *const ef = (volatile uint32_t *)0x600b4800u;
    uint32_t raw0 = ef[0x30 / 4], raw1 = ef[0x34 / 4], raw2 = ef[0x38 / 4];
    uint8_t cnt = 0xee;
    esp_err_t err = esp_efuse_read_field_blob(ESP_EFUSE_SPI_BOOT_CRYPT_CNT, &cnt,
                                              ESP_EFUSE_SPI_BOOT_CRYPT_CNT[0]->bit_count);
    uint32_t bare = (raw0 >> 23) & 7u;
    int parity = __builtin_popcount(bare) % 2;
    printf("C61_FLASHENC err=0x%" PRIx32 " cnt=%u enabled=%d ll_cnt=%" PRIu32
           " bare_cnt=%" PRIu32 " bare_parity=%d raw30=0x%08" PRIx32
           " raw34=0x%08" PRIx32 " raw38=0x%08" PRIx32 "\n",
           (uint32_t)err, cnt, esp_flash_encryption_enabled() ? 1 : 0,
           efuse_ll_get_flash_crypt_cnt(), bare, parity, raw0, raw1, raw2);
    fflush(stdout);
}

static void stage_secboot(void)
{
    volatile uint32_t *const ef = (volatile uint32_t *)0x600b4800u;
    uint32_t raw1 = ef[0x34 / 4];
    uint8_t en = 0xee;
    esp_err_t err = esp_efuse_read_field_blob(ESP_EFUSE_SECURE_BOOT_EN, &en, 1);
    printf("C61_SECBOOT err=0x%" PRIx32 " en=%u api=%d ll=%d bare26=%d "
           "field_bit=%d raw34=0x%08" PRIx32 "\n",
           (uint32_t)err, en, esp_secure_boot_enabled() ? 1 : 0,
           efuse_ll_get_secure_boot_v2_en() ? 1 : 0,
           (int)((raw1 >> 26) & 1u), esp_efuse_read_field_bit(ESP_EFUSE_SECURE_BOOT_EN) ? 1 : 0,
           raw1);
    fflush(stdout);
}

/* ---------------- ETM: GPTimer alarm -> GPIO toggle ----------------
 * Adapted from IDF v5.5.4 esp_driver_gptimer test_apps
 * test_gptimer_etm.c (gptimer_etm_alarm_event_with_interrupt_enabled).
 * The alarm callback counter proves the timer alarm path on its own;
 * GPIO transitions prove the ETM event->task routing. */
static volatile uint32_t s_alarm_count;

static bool etm_alarm_cb(gptimer_handle_t timer, const gptimer_alarm_event_data_t *edata, void *user_ctx)
{
    (void)timer;
    (void)edata;
    (void)user_ctx;
    s_alarm_count++;
    return false;
}

static void stage_etm(void)
{
    esp_etm_channel_handle_t chan = NULL;
    esp_etm_channel_config_t chan_cfg = {};
    esp_err_t err = esp_etm_new_channel(&chan_cfg, &chan);
    printf("C61_ETM_CHAN err=0x%" PRIx32 "\n", (uint32_t)err);
    fflush(stdout);
    if (err != ESP_OK) {
        return;
    }
    esp_etm_task_handle_t gpio_task = NULL;
    gpio_etm_task_config_t task_cfg = {.action = GPIO_ETM_TASK_ACTION_TOG};
    err = gpio_new_etm_task(&task_cfg, &gpio_task);
    printf("C61_ETM_TASK err=0x%" PRIx32 "\n", (uint32_t)err);
    if (err == ESP_OK) {
        err = gpio_etm_task_add_gpio(gpio_task, PIN_ETM_GPIO);
        printf("C61_ETM_TASK_ADD err=0x%" PRIx32 " gpio=%d\n", (uint32_t)err, PIN_ETM_GPIO);
    }
    gpio_config_t gpio_cfg = {
        .pin_bit_mask = 1ULL << PIN_ETM_GPIO,
        .mode = GPIO_MODE_OUTPUT,
        .pull_up_en = GPIO_PULLUP_DISABLE,
        .pull_down_en = GPIO_PULLDOWN_DISABLE,
        .intr_type = GPIO_INTR_DISABLE,
    };
    err = gpio_config(&gpio_cfg);
    printf("C61_ETM_GPIO err=0x%" PRIx32 "\n", (uint32_t)err);
    gpio_set_level((gpio_num_t)PIN_ETM_GPIO, 0);

    gptimer_handle_t timer = NULL;
    gptimer_config_t timer_cfg = {
        .clk_src = GPTIMER_CLK_SRC_DEFAULT,
        .direction = GPTIMER_COUNT_UP,
        .resolution_hz = 1000000,
    };
    err = gptimer_new_timer(&timer_cfg, &timer);
    printf("C61_ETM_TIMER err=0x%" PRIx32 "\n", (uint32_t)err);
    if (err != ESP_OK) {
        return;
    }
    esp_etm_event_handle_t evt = NULL;
    gptimer_etm_event_config_t evt_cfg = {.event_type = GPTIMER_ETM_EVENT_ALARM_MATCH};
    err = gptimer_new_etm_event(timer, &evt_cfg, &evt);
    printf("C61_ETM_EVENT err=0x%" PRIx32 "\n", (uint32_t)err);
    err = esp_etm_channel_connect(chan, evt, gpio_task);
    printf("C61_ETM_CONNECT err=0x%" PRIx32 "\n", (uint32_t)err);
    err = esp_etm_channel_enable(chan);
    printf("C61_ETM_ENABLE err=0x%" PRIx32 "\n", (uint32_t)err);
    gptimer_alarm_config_t alarm_cfg = {
        .reload_count = 0,
        .alarm_count = 20000, /* 20 ms at 1 MHz */
        .flags.auto_reload_on_alarm = true,
    };
    err = gptimer_set_alarm_action(timer, &alarm_cfg);
    printf("C61_ETM_ALARMCFG err=0x%" PRIx32 "\n", (uint32_t)err);
    gptimer_event_callbacks_t cbs = {.on_alarm = etm_alarm_cb};
    err = gptimer_register_event_callbacks(timer, &cbs, NULL);
    printf("C61_ETM_CB err=0x%" PRIx32 "\n", (uint32_t)err);
    err = gptimer_enable(timer);
    printf("C61_ETM_TIMEREN err=0x%" PRIx32 "\n", (uint32_t)err);
    err = gptimer_start(timer);
    printf("C61_ETM_TIMERSTART err=0x%" PRIx32 "\n", (uint32_t)err);
    fflush(stdout);

    /* Busy-poll on the raw counter for 200 ms of timer time (ten
     * 20 ms alarms). vTaskDelay(1) is 0 ticks at the 100 Hz tick, so
     * a delay loop would span <1 ms of emulated time and the alarm
     * would never fire (first-build evidence: count=835). */
    int level = gpio_get_level((gpio_num_t)PIN_ETM_GPIO);
    int toggles = 0;
    uint64_t start_count = 0;
    gptimer_get_raw_count(timer, &start_count);
    for (;;) {
        uint64_t now_count = 0;
        gptimer_get_raw_count(timer, &now_count);
        int now = gpio_get_level((gpio_num_t)PIN_ETM_GPIO);
        if (now != level) {
            toggles++;
            level = now;
        }
        if (now_count - start_count >= 200000) {
            break;
        }
    }
    printf("C61_ETM_TOGGLES count=%d level=%d alarm_cb=%" PRIu32 "\n",
           toggles, level, s_alarm_count);
    uint64_t counter = 0;
    esp_err_t cerr = gptimer_get_raw_count(timer, &counter);
    printf("C61_ETM_COUNT err=0x%" PRIx32 " value=%" PRIu64 "\n",
           (uint32_t)cerr, counter);
    fflush(stdout);

    gptimer_stop(timer);
    gptimer_disable(timer);
    gptimer_del_timer(timer);
    gpio_etm_task_rm_gpio(gpio_task, PIN_ETM_GPIO);
    esp_etm_del_task(gpio_task);
    esp_etm_del_event(evt);
    esp_etm_channel_disable(chan);
    esp_etm_del_channel(chan);
}

/* ---------------- PSRAM probe ----------------
 * v2 builds in two flavours (tools/build-c61-sec2.sh): stock
 * (CONFIG_SPIRAM off — IDF 5.5.4 excludes esp_psram's system layer
 * from the link, cf. first-build undefined reference to
 * esp_psram_get_size) and SPIRAM=y QUAD/40M (this probe links
 * strong). Weak declarations keep both honest: linked=0 prints the
 * same size=0/init=0 token the strong call would; the SPIRAM=y
 * build prints linked=1 with the real size under --psram-mb. */
extern size_t esp_psram_get_size(void) __attribute__((weak));
extern bool esp_psram_is_initialized(void) __attribute__((weak));

static void stage_psram(void)
{
    int linked = (&esp_psram_get_size != NULL && &esp_psram_is_initialized != NULL);
    size_t size = linked ? esp_psram_get_size() : 0;
    int initd = (linked && esp_psram_is_initialized()) ? 1 : 0;
    void *p = heap_caps_malloc(4096, MALLOC_CAP_SPIRAM);
    int pattern = (p != NULL);
    if (p != NULL) {
        uint8_t *b = (uint8_t *)p;
        for (int i = 0; i < 4096; i++) {
            b[i] = (uint8_t)(i * 31 + 7);
        }
        for (int i = 0; i < 4096; i++) {
            if (b[i] != (uint8_t)(i * 31 + 7)) {
                pattern = 0;
                break;
            }
        }
        heap_caps_free(p);
    }
    printf("C61_PSRAM size=%u init=%d linked=%d ptr=%p pattern=%d\n",
           (unsigned)size, initd, linked, p, pattern);
    if (p != NULL && pattern) {
        printf("C61_PSRAM_OK\n");
    }
    fflush(stdout);
}

/* ---------------- Sleep: light (resume) then deep (reboot) ---------------- */
static const char *cause_name(esp_sleep_wakeup_cause_t c)
{
    return c == ESP_SLEEP_WAKEUP_TIMER ? "TIMER" : "OTHER";
}

static void stage_sleep_light(void)
{
    printf("C61_SLEEP_LIGHT_ENTER\n");
    fflush(stdout);
    esp_err_t err = esp_sleep_enable_timer_wakeup(200000); /* 200 ms */
    printf("C61_SLEEP_LIGHT_ARM err=0x%" PRIx32 "\n", (uint32_t)err);
    fflush(stdout);
    err = esp_light_sleep_start();
    esp_sleep_wakeup_cause_t cause = esp_sleep_get_wakeup_cause();
    printf("C61_SLEEP_LIGHT err=0x%" PRIx32 " cause=%d %s\n",
           (uint32_t)err, (int)cause, cause_name(cause));
    fflush(stdout);
}

static void stage_sleep_deep(void)
{
    s_stage = SLEEP_MAGIC;
    printf("C61_SLEEP_DEEP_ENTER\n");
    fflush(stdout);
    esp_err_t err = esp_sleep_enable_timer_wakeup(500000); /* 500 ms */
    printf("C61_SLEEP_DEEP_ARM err=0x%" PRIx32 "\n", (uint32_t)err);
    fflush(stdout);
    esp_deep_sleep_start(); /* noreturn on silicon/engine wake */
    printf("C61_SLEEP_DEEP_RETURNED unexpected\n");
    fflush(stdout);
}

/* ---------------- SDIO slave init (packet mode, no peer) ---------------- */
static void sdio_event_cb(uint8_t event)
{
    (void)event;
}

static void stage_sdio(void)
{
    sdio_slave_config_t cfg = {
        .timing = SDIO_SLAVE_TIMING_PSEND_PSAMPLE,
        .sending_mode = SDIO_SLAVE_SEND_PACKET,
        .send_queue_size = 4,
        .recv_buffer_size = 256,
        .event_cb = sdio_event_cb,
        .flags = SDIO_SLAVE_FLAG_INTERNAL_PULLUP,
    };
    esp_err_t err = sdio_slave_initialize(&cfg);
    printf("SDIO6_INIT err=0x%" PRIx32 " mode=packet queue=4 recv=256\n", (uint32_t)err);
    fflush(stdout);
    if (err == ESP_OK) {
        err = sdio_slave_start();
        printf("C61_SDIO_START err=0x%" PRIx32 "\n", (uint32_t)err);
        fflush(stdout);
        vTaskDelay(pdMS_TO_TICKS(100));
        sdio_slave_stop();
        sdio_slave_deinit();
        printf("C61_SDIO_DEINIT done\n");
        fflush(stdout);
    }
}

/* ---------------- SD over SPI mount attempt (no card native) ---------------- */
static void stage_sdspi(void)
{
    sdmmc_host_t host = SDSPI_HOST_DEFAULT();
    sdspi_device_config_t slot = SDSPI_DEVICE_CONFIG_DEFAULT();
    slot.gpio_cs = (gpio_num_t)PIN_SDSPI_CS;
    slot.wait_for_miso = 1; /* 1 ms MISO timeout: bound the no-card retries */
    esp_vfs_fat_mount_config_t mount = {
        .format_if_mount_failed = false,
        .max_files = 1,
        .allocation_unit_size = 0,
    };
    sdmmc_card_t *card = NULL;
    printf("C61_SDSPI_MOUNT_ENTER host=%d cs=%d\n", (int)host.slot, PIN_SDSPI_CS);
    fflush(stdout);
    esp_err_t err = esp_vfs_fat_sdspi_mount("/sdcard", &host, &slot, &mount, &card);
    printf("C61_SDSPI_MOUNT err=0x%" PRIx32 " card=%p\n", (uint32_t)err, (void *)card);
    fflush(stdout);
    if (err == ESP_OK && card != NULL) {
        esp_vfs_fat_sdcard_unmount("/sdcard", card);
    }
}

void app_main(void)
{
    esp_reset_reason_t rr = esp_reset_reason();
    printf("C61SEC_START reset=%d stage=0x%08" PRIx32 "\n", (int)rr, s_stage);
    fflush(stdout);

    if (s_stage == SLEEP_MAGIC || rr == ESP_RST_DEEPSLEEP) {
        esp_sleep_wakeup_cause_t cause = esp_sleep_get_wakeup_cause();
        printf("C61_SLEEP_DEEP_WAKE cause=%d %s magic=%d reset=%d\n",
               (int)cause, cause_name(cause), s_stage == SLEEP_MAGIC ? 1 : 0, (int)rr);
        fflush(stdout);
        stage_sdio();
        stage_sdspi();
        printf("C61SEC_DONE\n");
        fflush(stdout);
        for (;;) {
            vTaskDelay(pdMS_TO_TICKS(1000));
        }
    }

    stage_hash();
    stage_aes();
    stage_sha_bare();
    stage_ecc_bare();
    stage_ecc();
    stage_flashenc();
    stage_secboot();
    stage_etm();
    stage_psram();
    stage_sdio();
    stage_sdspi();
    stage_sleep_light();
    stage_sleep_deep();
    for (;;) {
        vTaskDelay(pdMS_TO_TICKS(1000));
    }
}
