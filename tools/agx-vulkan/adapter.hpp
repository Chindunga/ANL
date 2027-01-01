#pragma once
#include <cstdint>
#include <string_view>

// Deliberately independent of the Vulkan headers: host-testable policy.
// CPU or virtual devices may spoof a PCI vendor ID; never accept those in
// explicit physical-GPU modes.
namespace agx_host {
constexpr uint32_t vendor(std::string_view requested) {
    return requested == "intel" ? 0x8086u : requested == "amd" ? 0x1002u :
           requested == "nvidia" ? 0x10deu : requested == "mtt" ? 0x1ed5u : 0u;
}
constexpr bool valid(std::string_view requested) {
    return requested == "any" || requested == "cpu" || vendor(requested) != 0;
}
constexpr bool matches(std::string_view requested, uint32_t id, bool gpu, bool cpu) {
    if (!valid(requested)) return false;
    if (requested == "any") return true;
    if (requested == "cpu") return cpu;
    return gpu && !cpu && vendor(requested) == id;
}
}
