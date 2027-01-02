# Minimal boot-marker smoke app for esp32sim. The same source is built per chip:
#   idf.py set-target esp32c3 build
#   idf.py set-target esp32s3 build
#   ...
# It intentionally has no components beyond the IDF defaults, so it builds wherever
# examples/hello_world does. See ../README.md and ./README.md for the emulator run commands.
cmake_minimum_required(VERSION 3.16)

include($ENV{IDF_PATH}/tools/cmake/project.cmake)
project(smoke)
