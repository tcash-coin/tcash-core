project(nheqminer)
cmake_minimum_required(VERSION 3.5)

# So `ctest` in the build directory runs the solver tests.
enable_testing()

# TCASH (GPU1-6, security): no build RPATH. CMake would add the directory of the xenoncat objects
# (linked as imported shared libraries from `../nheqminer/cpu_xenoncat/asm_linux`) to every
# executable's RUNPATH; the loader resolves that relative path against the current working
# directory, so a library planted there (e.g. libc.so.6) would be loaded. Nothing needs a build
# RPATH: the objects are linked in, all other libraries come from the system.
set(CMAKE_SKIP_BUILD_RPATH TRUE)

set(CMAKE_CXX_FLAGS "${CMAKE_CXX_FLAGS} -std=c++11") #  -Wall

## Enable solvers here
#### older slower
option(USE_CPU_TROMP "USE CPU_TROMP" OFF)
option(USE_CUDA_TROMP "USE CUDA_TROMP" OFF)
#### faster
option(USE_CPU_XENONCAT "USE CPU_XENONCAT" ON)
#### any Equihash parameters, e.g. Regtest (48, 5); slower, off the (200, 9) fast path
option(USE_CPU_GENERIC "USE CPU_GENERIC" ON)
# Off by default: cuda_djezo is GPL-3.0, so a build with it is GPL-3.0 as a whole (PINS.md).
option(USE_CUDA_DJEZO "USE CUDA_DJEZO" OFF)

## Add solvers here
if (USE_CPU_TROMP)
    add_definitions(-DUSE_CPU_TROMP)
    message("-- USE_CPU_TROMP DEFINED")
endif()
if (USE_CPU_XENONCAT)
    add_definitions(-DUSE_CPU_XENONCAT)
    message("-- USE_CPU_XENONCAT DEFINED")
endif()
if (USE_CPU_GENERIC)
    add_definitions(-DUSE_CPU_GENERIC)
    message("-- USE_CPU_GENERIC DEFINED")
endif()
if (USE_CUDA_TROMP)
    add_definitions(-DUSE_CUDA_TROMP)
    message("-- USE_CUDA_TROMP DEFINED")
endif()
if (USE_CUDA_DJEZO)
    add_definitions(-DUSE_CUDA_DJEZO)
    message("-- USE_CUDA_DJEZO DEFINED")

    # TCASH (GPU1, PLAN P44): cuda_djezo is built with CMake's CUDA language (3.18 or newer).
    if (CMAKE_VERSION VERSION_LESS 3.18)
        message(FATAL_ERROR "USE_CUDA_DJEZO needs CMake 3.18 or newer")
    endif()
    cmake_policy(SET CMP0104 NEW) # honour CMAKE_CUDA_ARCHITECTURES
    # GPU code for every NVIDIA generation CUDA 12 builds for: Maxwell (sm_50, 52), Pascal (60, 61),
    # Volta (70), Turing (75), Ampere (80, 86), Ada (89), Hopper (90), plus PTX for compute_90 so the
    # driver can compile it for newer GPUs (Blackwell). `-DCOMPUTE=86` (upstream's option) or
    # `-DCMAKE_CUDA_ARCHITECTURES=...` builds for fewer.
    if (NOT DEFINED CMAKE_CUDA_ARCHITECTURES)
        if (COMPUTE AND (COMPUTE GREATER 0))
            set(CMAKE_CUDA_ARCHITECTURES ${COMPUTE})
        else()
            set(CMAKE_CUDA_ARCHITECTURES 50-real 52-real 60-real 61-real 70-real 75-real 80-real 86-real 89-real 90-real 90-virtual)
        endif()
    endif()
    # Link the CUDA runtime (libcudart.so.12) dynamically: it comes from the user's CUDA
    # installation, not from our package (PLAN P44). Static is still possible for a local build.
    set(CMAKE_CUDA_RUNTIME_LIBRARY Shared CACHE STRING "CUDA runtime: Shared (TCASH default) or Static")
    enable_language(CUDA)
endif()


########
# LINUX
if(CMAKE_COMPILER_IS_GNUCXX)
#    # use native cpu features
#    set(CMAKE_C_FLAGS "${CMAKE_C_FLAGS} -march=native -fPIC")
#    set(CMAKE_CXX_FLAGS "${CMAKE_CXX_FLAGS} -march=native -fPIC")

#    # optimizations
#    add_definitions(-O3)

    # use
    set(CMAKE_C_FLAGS "${CMAKE_C_FLAGS} -m64 -msse2")
    set(CMAKE_CXX_FLAGS "${CMAKE_CXX_FLAGS} -m64 -msse2")
    # optimizations
    add_definitions(-O2)
endif()

# Common
include_directories(${nheqminer_SOURCE_DIR}/nheqminer)

# BOOST
#find_package(Threads REQUIRED COMPONENTS)
# compile boost staticaly
set(Boost_USE_STATIC_LIBS ON)
set(CMAKE_FIND_LIBRARY_SUFFIXES ".a")
#set(BUILD_SHARED_LIBRARIES OFF)
#set(CMAKE_EXE_LINKER_FLAGS "-static-libgcc -static-libstdc++ -static")
find_package(Boost REQUIRED COMPONENTS system log_setup log date_time filesystem thread)

if (Boost_FOUND)
  # From the offical documentation:
  # Add include directories to the build. [...] If the SYSTEM option is given,
  # the compiler will be told the directories are meant as system include
  # directories on some platforms (signalling this setting might achieve effects
  # such as the compiler skipping warnings [...])."
  include_directories (SYSTEM ${Boost_INCLUDE_DIR})

  # From the offical documentation:
  # "Specify directories in which the linker will look for libraries. [...] Note
  # that this command is rarely necessary. Library locations returned by
  # find_package() and find_library() are absolute paths. Pass these absolute
  # library file paths directly to the target_link_libraries() command. CMake
  # will ensure the linker finds them."
  link_directories (${Boost_LIBRARY_DIRS})
else()
    message("Boost_FOUND NOT FOUND")
endif ()

include_directories(${CMAKE_CURRENT_BINARY_DIR}/../)

set(SOURCE_FILES
    # sources
    nheqminer/amount.cpp
    nheqminer/api.cpp
    nheqminer/arith_uint256.cpp
    nheqminer/crypto/sha256.cpp
    nheqminer/json/json_spirit_reader.cpp
    nheqminer/json/json_spirit_value.cpp
    nheqminer/json/json_spirit_writer.cpp
    nheqminer/libstratum/ZcashStratum.cpp
    nheqminer/main.cpp
    nheqminer/primitives/block.cpp
    nheqminer/speed.cpp
    nheqminer/uint256.cpp
    nheqminer/utilstrencodings.cpp
    # headers
    nheqminer/amount.h
    nheqminer/api.hpp
    nheqminer/arith_uint256.h
    nheqminer/crypto/sha256.h
    nheqminer/hash.h
    nheqminer/json/json_spirit.h
    nheqminer/json/json_spirit_error_position.h
    nheqminer/json/json_spirit_reader.h
    nheqminer/json/json_spirit_reader_template.h
    nheqminer/json/json_spirit_stream_reader.h
    nheqminer/json/json_spirit_utils.h
    nheqminer/json/json_spirit_value.h
    nheqminer/json/json_spirit_writer.h
    nheqminer/json/json_spirit_writer_template.h
    nheqminer/libstratum/StratumClient.cpp
    nheqminer/libstratum/StratumClient.h
    nheqminer/libstratum/ZcashStratum.cpp
    nheqminer/libstratum/ZcashStratum.h
    nheqminer/primitives/block.h
    nheqminer/primitives/transaction.h
    nheqminer/script/script.h
    nheqminer/serialize.h
    nheqminer/speed.hpp
    nheqminer/streams.h
    nheqminer/support/allocators/zeroafterfree.h
    nheqminer/tinyformat.h
    nheqminer/uint252.h
    nheqminer/uint256.h
    nheqminer/utilstrencodings.h
    nheqminer/version.h
    nheqminer/zcash/JoinSplit.hpp
    nheqminer/zcash/NoteEncryption.hpp
    nheqminer/zcash/Proof.hpp
    nheqminer/zcash/Zcash.h
    nheqminer/SolverStub.h # just a stub

    nheqminer/AvailableSolvers.h
    nheqminer/ISolver.h
    nheqminer/Solver.h
    nheqminer/MinerFactory.h
    nheqminer/MinerFactory.cpp

    # make same path on windows
    #blake shared
    # src
    blake2/blake2bx.cpp
    # headers
    blake2/blake2.h
    blake2/blake2b-load-sse2.h
    blake2/blake2b-load-sse41.h
    blake2/blake2b-round.h
    blake2/blake2-config.h
    blake2/blake2-impl.h
    blake2/blake2-round.h
    )

#set(LIBS ${LIBS} ${Threads_LIBRARIES} ${Boost_LIBRARIES})
set(LIBS ${LIBS} ${Boost_LIBRARIES})

message("-- CXXFLAGS: ${CMAKE_CXX_FLAGS}")
message("-- LIBS: ${LIBS}")

if (USE_CPU_TROMP)
    add_subdirectory(cpu_tromp)
endif()
if (USE_CPU_XENONCAT)
    add_subdirectory(cpu_xenoncat)
endif()
if (USE_CPU_GENERIC)
    add_subdirectory(cpu_generic)
endif()
if (USE_CUDA_TROMP)
    add_subdirectory(cuda_tromp)
endif()
if (USE_CUDA_DJEZO)
    add_subdirectory(cuda_djezo)
endif()

#add_subdirectory(cpu_xenoncat)

ADD_EXECUTABLE(${PROJECT_NAME} ${SOURCE_FILES})

#target_link_libraries(${PROJECT_NAME} ${LIBS} ${CUDA_LIBRARIES} )
target_link_libraries(${PROJECT_NAME} ${CMAKE_THREAD_LIBS_INIT} ${LIBS} )

# link libs
if (USE_CPU_TROMP)
    target_link_libraries(${PROJECT_NAME} cpu_tromp)
endif()
if (USE_CPU_XENONCAT)
    add_library ( xenoncat_avx1 SHARED IMPORTED GLOBAL )
    set_target_properties ( xenoncat_avx1 PROPERTIES IMPORTED_LOCATION "../nheqminer/cpu_xenoncat/asm_linux/equihash_avx1.o" )
    add_library ( xenoncat_avx2 SHARED IMPORTED GLOBAL )
    set_target_properties ( xenoncat_avx2 PROPERTIES IMPORTED_LOCATION "../nheqminer/cpu_xenoncat/asm_linux/equihash_avx2.o" )
    target_link_libraries(${PROJECT_NAME} cpu_xenoncat xenoncat_avx1 xenoncat_avx2)
endif()
if (USE_CPU_GENERIC)
    # TCASH (CHANGES REL1a): the release build passes the full path of libsodium.a here, so the
    # binary needs no libsodium on the machine that runs it. Default: the system's shared library.
    set(SODIUM_LIBRARY sodium CACHE STRING "libsodium to link: a library name or the full path of libsodium.a")
    target_link_libraries(${PROJECT_NAME} cpu_generic ${SODIUM_LIBRARY})
endif()
if (USE_CUDA_TROMP)
    target_link_libraries(${PROJECT_NAME} cuda_tromp)
endif()
if (USE_CUDA_DJEZO)
    target_link_libraries(${PROJECT_NAME} cuda_djezo)
    # TCASH (GPU1): where NVIDIA's CUDA installers put libcudart.so.12, searched after
    # LD_LIBRARY_PATH and before the system's library cache (a RUNPATH), for installs that don't
    # register their directory with ldconfig (CMAKE_SKIP_BUILD_RPATH above leaves only these).
    if (UNIX AND CMAKE_CUDA_RUNTIME_LIBRARY STREQUAL "Shared")
        target_link_libraries(${PROJECT_NAME} "-Wl,-rpath,/usr/local/cuda/lib64:/usr/local/cuda-12/lib64")
    endif()
endif()

include(CTest)
if (BUILD_TESTING)
    set(STRATUM_TEST_SOURCES ${SOURCE_FILES})
    list(REMOVE_ITEM STRATUM_TEST_SOURCES nheqminer/main.cpp nheqminer/MinerFactory.cpp)
    # TCASH: built by default (no EXCLUDE_FROM_ALL), so `cmake --build` then `ctest` runs it
    # instead of reporting it as "Not Run".
    add_executable(stratum_non_clean_jobs
        tests/stratum_non_clean_jobs.cpp ${STRATUM_TEST_SOURCES})
    target_link_libraries(stratum_non_clean_jobs ${CMAKE_THREAD_LIBS_INIT} ${LIBS})
    add_test(NAME stratum_non_clean_jobs COMMAND stratum_non_clean_jobs)
    set_tests_properties(stratum_non_clean_jobs PROPERTIES TIMEOUT 20)
    # TCASH (CHANGES POOL-12): reconnects with backoff after a drop or a refused worker.
    add_executable(stratum_reconnect
        tests/stratum_reconnect.cpp ${STRATUM_TEST_SOURCES})
    target_link_libraries(stratum_reconnect ${CMAKE_THREAD_LIBS_INIT} ${LIBS})
    add_test(NAME stratum_reconnect COMMAND stratum_reconnect)
    set_tests_properties(stratum_reconnect PROPERTIES TIMEOUT 30)
endif()
