# Verify-first: v6.1 has no esp_now component; esp_now.h/api live in esp_wifi.
idf_component_register(SRCS "main.c" INCLUDE_DIRS "." REQUIRES esp_wifi nvs_flash esp_netif)
