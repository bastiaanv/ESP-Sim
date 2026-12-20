# ESP-Sim: an Omnipod DASH pod simulator for the ESP32-S3.
# Build with ESP-IDF v5.5:  idf.py build flash monitor
cmake_minimum_required(VERSION 3.16)
include($ENV{IDF_PATH}/tools/cmake/project.cmake)
# NimBLE runs one security procedure at a time by default (BLE_SM_MAX_PROCS 1,
# no Kconfig option): a second link's encryption request that comes while
# another link is being secured is refused without a key lookup, which a phone
# reports as a missing key. The board is a pump and a CGM, and one phone
# reconnects to both within a second, so allow one per link.
idf_build_set_property(COMPILE_DEFINITIONS "MYNEWT_VAL_BLE_SM_MAX_PROCS=4" APPEND)
project(esp_sim_dash)
