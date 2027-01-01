#include "adapter.hpp"
using agx_host::matches;
static_assert(matches("intel", 0x8086, true, false));
static_assert(matches("amd", 0x1002, true, false));
static_assert(matches("nvidia", 0x10de, true, false));
static_assert(matches("mtt", 0x1ed5, true, false));
static_assert(!matches("mtt", 0x1ed5, false, true));
static_assert(!matches("nvidia", 0x10de, false, false));
static_assert(!matches("amd", 0x8086, true, false));
static_assert(!matches("intel", 0x8086, true, true));
static_assert(!matches("unknown", 0, true, false));
static_assert(matches("cpu", 0, false, true));
static_assert(matches("any", 0, false, false));
int main() {}
