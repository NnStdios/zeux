# CMake toolchain for the C/C++ code cargo builds for x86_64 Linux on Windows (BoringSSL, under
# zeux-discord's wreq): `zig cc`/`zig c++` through this folder's wrappers, aimed at glibc 2.31
# like the Rust side. scripts/build-linux.ps1 hands it to cmake-rs.
set(CMAKE_SYSTEM_NAME Linux)
set(CMAKE_SYSTEM_PROCESSOR x86_64)
set(CMAKE_C_COMPILER "${CMAKE_CURRENT_LIST_DIR}/zigcc.cmd")
set(CMAKE_CXX_COMPILER "${CMAKE_CURRENT_LIST_DIR}/zigcxx.cmd")
set(CMAKE_ASM_COMPILER "${CMAKE_CURRENT_LIST_DIR}/zigcc.cmd")
set(CMAKE_AR "${CMAKE_CURRENT_LIST_DIR}/zigar.cmd" CACHE FILEPATH "")
set(CMAKE_RANLIB "${CMAKE_CURRENT_LIST_DIR}/zigranlib.cmd" CACHE FILEPATH "")
