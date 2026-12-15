// ESP32-S31 secread stimulus (FIXEDBIN #3): flash-encryption / secure-boot
// eFuse readback. Bare-register decode mirrors the engine (esp32s31/src/
// efuse.rs:51-62, IDF v6.1 efuse_reg.h): EFUSE base 0x20715000,
// RD_REPEAT_DATA1 +0x34 bits[23:21] SPI_BOOT_CRYPT_CNT (odd parity =
// flash encryption enabled), RD_REPEAT_DATA2 +0x38 KEY_PURPOSE_0 [4:0],
// RD_REPEAT_DATA3 +0x3c bit2 SECURE_BOOT_EN, RD_REPEAT_DATA5 +0x44 bit11
// SECURE_BOOT_SHA384_EN, EFUSE_DATE +0x190. IDF API calls are __has_include
// guarded (esp_flash_encrypt_enabled / esp_secure_boot_v2_enabled); verify
// those two names against the IDF tree before the first build (resume
// checklist in docs/evidence/s31-fixtures3/README.md) — the bare decode is
// authoritative either way. Default (unseeded) image reads all-zero.
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"

#if __has_include("esp_flash_encrypt.h")
#include "esp_flash_encrypt.h"
#define HAVE_IDF_FLASH_ENC 1
#endif
#if __has_include("esp_secure_boot.h")
#include "esp_secure_boot.h"
#define HAVE_IDF_SECBOOT 1
#endif

/* Named EFUSE_REGS: plain EFUSE collides with soc/efuse_periph.h's
 * extern efuse_dev_t EFUSE (pulled in via esp_secure_boot.h). */
static volatile uint32_t *const EFUSE_REGS = (volatile uint32_t *)0x20715000u;
#define R(off) EFUSE_REGS[(off) / 4]

void app_main(void)
{
    uint32_t d1 = R(0x34), d2 = R(0x38), d3 = R(0x3c), d5 = R(0x44);
    uint32_t cnt = (d1 >> 21) & 7u;
    int flash_enc = (__builtin_popcount(cnt) % 2 == 1);
    int secboot = (d3 >> 2) & 1u;
    int secboot_sha384 = (d5 >> 11) & 1u;

    printf("EFUSE_DATE=0x%08" PRIx32 "\n", R(0x190));
    printf("EFUSE_DATA1=0x%08" PRIx32 " DATA2=0x%08" PRIx32 " DATA3=0x%08" PRIx32 " DATA5=0x%08" PRIx32 "\n",
           d1, d2, d3, d5);
    printf("FLASHENC_ENABLED=%d FLASHENC_CNT=%" PRIu32 " KEY_PURPOSE0=%" PRIu32 "\n",
           flash_enc, cnt, d2 & 31u);
    printf("SECBOOT_ENABLED=%d SECBOOT_SHA384=%d\n", secboot, secboot_sha384);
#ifdef HAVE_IDF_FLASH_ENC
    /* Verify-first (v6.1 tree): the API is esp_flash_encryption_enabled()
     * (bootloader_support/include/esp_flash_encrypt.h:42). */
    printf("IDF_FLASHENC_ENABLED=%d\n", esp_flash_encryption_enabled() ? 1 : 0);
#endif
#ifdef HAVE_IDF_SECBOOT
    /* Verify-first: no esp_secure_boot_v2_enabled in v6.1; the unified
     * esp_secure_boot_enabled() (esp_secure_boot.h:104) reads v1/v2-selected
     * eFuse. Bare decode above remains authoritative. */
    printf("IDF_SECBOOT_ENABLED=%d\n", esp_secure_boot_enabled() ? 1 : 0);
#endif
    printf("SECREAD_DONE\n");
    fflush(stdout);
    for (;;) vTaskDelay(pdMS_TO_TICKS(1000));
}
