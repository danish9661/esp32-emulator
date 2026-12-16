idf_component_register(SRCS "main.c" INCLUDE_DIRS "."
    REQUIRES mbedtls bootloader_support efuse esp_driver_gpio
             esp_driver_gptimer esp_driver_sdio esp_driver_sdspi fatfs
             esp_psram esp_hw_support heap)
