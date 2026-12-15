# esp_timer: direct include in main.c (v6.1 strict REQUIRES).
idf_component_register(SRCS "main.c" INCLUDE_DIRS "." REQUIRES usb esp_timer)
