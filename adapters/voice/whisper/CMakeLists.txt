cmake_minimum_required(VERSION 3.20)
project(brownie_voice_whisper LANGUAGES C CXX)

if(NOT CMAKE_SYSTEM_NAME STREQUAL "Darwin" OR NOT CMAKE_SYSTEM_PROCESSOR STREQUAL "arm64")
    message(FATAL_ERROR "BROWNIE Voice requires a native Apple silicon build")
endif()

# Local checkout only. No dependency or model downloads during the build.
set(WHISPER_SRC "" CACHE PATH "Path to the pinned upstream whisper.cpp checkout")
if(NOT EXISTS "${WHISPER_SRC}/include/whisper.h")
    message(FATAL_ERROR "Supply -DWHISPER_SRC=/absolute/path/to/whisper.cpp")
endif()
find_package(Git REQUIRED)
execute_process(COMMAND "${GIT_EXECUTABLE}" rev-parse HEAD
    WORKING_DIRECTORY "${WHISPER_SRC}" OUTPUT_VARIABLE whisper_revision
    OUTPUT_STRIP_TRAILING_WHITESPACE COMMAND_ERROR_IS_FATAL ANY)
if(NOT whisper_revision STREQUAL "aba02defd6bb6ff5de63721c21e3456645c153e2")
    message(FATAL_ERROR "Unexpected whisper.cpp revision")
endif()

foreach(option BUILD_SHARED_LIBS WHISPER_BUILD_EXAMPLES WHISPER_BUILD_TESTS
               WHISPER_BUILD_SERVER GGML_OPENMP GGML_BACKEND_DL GGML_CCACHE)
    set(${option} OFF CACHE BOOL "" FORCE)
endforeach()
set(GGML_METAL ON CACHE BOOL "" FORCE)
set(GGML_METAL_EMBED_LIBRARY ON CACHE BOOL "" FORCE)
add_subdirectory("${WHISPER_SRC}" whisper-source EXCLUDE_FROM_ALL)

add_executable(brownie-voice-whisper worker.cpp)
target_compile_features(brownie-voice-whisper PRIVATE cxx_std_20)
target_link_libraries(brownie-voice-whisper PRIVATE whisper "-framework CoreFoundation")
set_target_properties(brownie-voice-whisper PROPERTIES
    RUNTIME_OUTPUT_DIRECTORY "${CMAKE_BINARY_DIR}/bin")
