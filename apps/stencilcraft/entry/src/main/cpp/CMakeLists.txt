cmake_minimum_required(VERSION 3.5.0)
project(stencilcraft)

set(NATIVERENDER_ROOT_PATH ${CMAKE_CURRENT_SOURCE_DIR})
include_directories(${NATIVERENDER_ROOT_PATH} ${NATIVERENDER_ROOT_PATH}/include)

# libstencilcraft_bridge.a: cross-compiled (aarch64-unknown-linux-ohos) Rust staticlib holding
# vendored upstream stencilcraft-geom/-doc/-kerf/-tiling + stencilcraft-machine + craft-machine
# (craft-plotter, craft-gcode, craft-geom, craft-pathops) and the C ABI bridge.
set(STENCILCRAFT_BRIDGE ${CMAKE_CURRENT_SOURCE_DIR}/prebuilt/libstencilcraft_bridge.a)

add_library(stencilcraft SHARED napi_init.cpp)
target_link_libraries(stencilcraft PUBLIC
    ${STENCILCRAFT_BRIDGE}
    libace_napi.z.so
    libhilog_ndk.z.so
    libc++_shared.so
    usb_ndk.z
    dl
    m)
