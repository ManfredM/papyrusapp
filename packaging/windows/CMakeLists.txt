# DET-PAP-234: the Papyrus Windows host. Built and tested only on the GitHub
# Windows runner (REQ-PAP-259); the contract library is portable C++.
cmake_minimum_required(VERSION 3.25)
project(PapyrusWindowsHost LANGUAGES CXX)

if(NOT WIN32 OR NOT CMAKE_SIZEOF_VOID_P EQUAL 8)
  message(FATAL_ERROR "The Papyrus Windows host requires a 64-bit Windows toolchain")
endif()
set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_MSVC_RUNTIME_LIBRARY "MultiThreaded$<$<CONFIG:Debug>:Debug>")
set(PAPYRUS_DEFINITIONS UNICODE _UNICODE WIN32_LEAN_AND_MEAN NOMINMAX)

add_library(papyrus_host_contract STATIC host_contract.cpp)
target_compile_definitions(papyrus_host_contract PRIVATE ${PAPYRUS_DEFINITIONS})
target_compile_options(papyrus_host_contract PRIVATE /W4 /WX /permissive- /guard:cf /utf-8)

if(NOT DEFINED WEBVIEW2_SDK_DIR)
  message(FATAL_ERROR "Set WEBVIEW2_SDK_DIR to the pinned, hash-verified Microsoft.Web.WebView2 package root")
endif()
add_executable(Papyrus WIN32 main.cpp thumbnail.cpp screenshot.cpp)
target_compile_definitions(Papyrus PRIVATE ${PAPYRUS_DEFINITIONS})
target_compile_options(Papyrus PRIVATE /W4 /WX /permissive- /guard:cf /utf-8)
target_link_options(Papyrus PRIVATE /DYNAMICBASE /NXCOMPAT /HIGHENTROPYVA /CETCOMPAT /GUARD:CF)
target_include_directories(Papyrus PRIVATE "${WEBVIEW2_SDK_DIR}/build/native/include")
target_link_libraries(Papyrus PRIVATE papyrus_host_contract
  "${WEBVIEW2_SDK_DIR}/build/native/x64/WebView2LoaderStatic.lib"
  comctl32 ole32 runtimeobject shell32 user32 advapi32 version windowscodecs winhttp)

enable_testing()
add_executable(papyrus_host_contract_tests host_contract_tests.cpp)
target_compile_definitions(papyrus_host_contract_tests PRIVATE ${PAPYRUS_DEFINITIONS})
target_compile_options(papyrus_host_contract_tests PRIVATE /W4 /WX /permissive- /utf-8)
target_link_libraries(papyrus_host_contract_tests PRIVATE papyrus_host_contract)
add_test(NAME UT-PAP-370 COMMAND papyrus_host_contract_tests)
# IT-PAP-358 (issue #1158): the built Papyrus.exe draws a real offline preview.
add_test(NAME IT-PAP-358
  COMMAND python "${CMAKE_CURRENT_SOURCE_DIR}/../../tests/windows_thumbnail_smoke.py" "$<TARGET_FILE:Papyrus>")
add_test(NAME UT-PAP-1049 COMMAND papyrus_host_contract_tests)
add_test(NAME UT-PAP-1163 COMMAND papyrus_host_contract_tests)
