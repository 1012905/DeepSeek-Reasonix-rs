cmake_minimum_required(VERSION 3.20)
project(anti-doubao-sandbox VERSION 1.0.0 LANGUAGES C CXX)

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)

if(NOT WIN32)
  message(FATAL_ERROR "anti-doubao-sandbox 只支持 Windows")
endif()
if(NOT CMAKE_SIZEOF_VOID_P EQUAL 8)
  message(FATAL_ERROR "anti-doubao-sandbox 只支持 x64（x86_64 MinGW）")
endif()

add_subdirectory(third_party/minhook)

add_library(anti_doubao_common STATIC
  src/common/bad_log.c
  src/common/bad_inject.c
)
target_include_directories(anti_doubao_common PUBLIC ${CMAKE_CURRENT_SOURCE_DIR}/src/common)
target_compile_definitions(anti_doubao_common PUBLIC UNICODE _UNICODE WIN32_LEAN_AND_MEAN)

# ------------------------------------------------------------------
#  anti-doubao-sandbox.dll
# ------------------------------------------------------------------
add_library(anti-doubao-sandbox SHARED src/sandbox/hook_dll.cpp)
target_link_libraries(anti-doubao-sandbox PRIVATE minhook anti_doubao_common)
target_link_options(anti-doubao-sandbox PRIVATE
  -static -Wl,--exclude-all-symbols)
set_target_properties(anti-doubao-sandbox PROPERTIES
  PREFIX ""
  OUTPUT_NAME "anti-doubao-sandbox")

# ------------------------------------------------------------------
#  doubao-injector.exe
# ------------------------------------------------------------------
add_executable(doubao-injector src/injector/injector.cpp)
target_link_libraries(doubao-injector PRIVATE anti_doubao_common)
target_link_options(doubao-injector PRIVATE
  -municode -static)
set_target_properties(doubao-injector PROPERTIES
  OUTPUT_NAME "doubao-injector")

# ------------------------------------------------------------------
#  可选测试工具，不进 dist
# ------------------------------------------------------------------
option(ANTI_DOUBAO_BUILD_TESTDEL "Build anti-doubao-sandbox-testdel helper" OFF)
if(ANTI_DOUBAO_BUILD_TESTDEL)
  add_executable(anti-doubao-sandbox-testdel src/test/testdel.cpp)
  target_link_options(anti-doubao-sandbox-testdel PRIVATE
    -municode -static-libgcc -static-libstdc++)
  set_target_properties(anti-doubao-sandbox-testdel PROPERTIES
    OUTPUT_NAME "anti-doubao-sandbox-testdel")
endif()

# 两个主产物落在 build 根目录，build.cmd 直接从这里复制到 dist
set_target_properties(doubao-injector anti-doubao-sandbox
  PROPERTIES
  RUNTIME_OUTPUT_DIRECTORY ${CMAKE_BINARY_DIR}
  LIBRARY_OUTPUT_DIRECTORY ${CMAKE_BINARY_DIR})
