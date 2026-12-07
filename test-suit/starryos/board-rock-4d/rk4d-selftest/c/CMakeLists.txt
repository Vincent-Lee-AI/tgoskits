cmake_minimum_required(VERSION 3.20)
project(rk4d-selftest C)

add_executable(rk4d-selftest src/main.c)
target_compile_options(rk4d-selftest PRIVATE -Wall -Wextra -Werror -O2)
target_link_options(rk4d-selftest PRIVATE -static)
install(TARGETS rk4d-selftest RUNTIME DESTINATION usr/bin)