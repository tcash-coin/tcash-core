set(EXECUTABLE cuda_djezo)

# TCASH (GPU1): built with CMake's own CUDA support instead of the deprecated FindCUDA module. The
# top-level CMakeLists.txt enables the CUDA language and sets the GPU architectures
# (CMAKE_CUDA_ARCHITECTURES) and how the CUDA runtime is linked (CMAKE_CUDA_RUNTIME_LIBRARY).

set(SRC_LIST
    cuda_djezo.cpp
    equi_miner.cu )
set(HEADERS
    cuda_djezo.hpp
    eqcuda.hpp
    )

add_library(${EXECUTABLE} STATIC ${SRC_LIST} ${HEADERS})
# Upstream's nvcc options: cache global loads in L1 (-dlcm=ca), stream stores (-dscm=cs), print
# each kernel's register and shared-memory use (-v; a kernel that needs too many registers for its
# block size fails to launch on a GPU, so the build log is worth reading).
target_compile_options(${EXECUTABLE} PRIVATE
    $<$<COMPILE_LANGUAGE:CUDA>:-D_FORCE_INLINES --disable-warnings -Wno-deprecated-gpu-targets --ptxas-options=-v -Xptxas=-dlcm=ca -Xptxas=-dscm=cs -O3>)
# cuda_djezo.cpp is plain C++ that includes cuda.h and cuda_runtime.h.
target_include_directories(${EXECUTABLE} PRIVATE ${CMAKE_CUDA_TOOLKIT_INCLUDE_DIRECTORIES} ..)
# The driver API (cuDeviceGet, cuCtxCreate) comes from the NVIDIA driver's libcuda.so.1; the
# release build links against the CUDA toolkit's stub (release/build-cuda-in-container.sh).
target_link_libraries(${EXECUTABLE} cuda)

message("-- CUDA architectures: ${CMAKE_CUDA_ARCHITECTURES}; CUDA runtime: ${CMAKE_CUDA_RUNTIME_LIBRARY}")

install( TARGETS ${EXECUTABLE} RUNTIME DESTINATION bin ARCHIVE DESTINATION lib LIBRARY DESTINATION lib )
install( FILES ${HEADERS} DESTINATION include/${EXECUTABLE} )
