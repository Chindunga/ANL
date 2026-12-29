/* AuroraOS AGX experimental ABI 0.2.0. Descriptor layout only.
 * No callable C functions or stable binary compatibility are promised yet.
 */
#ifndef AURORA_AGX_H
#define AURORA_AGX_H
#include <stdint.h>

#define AGX_API_VERSION UINT32_C(8192)
#define AGX_FORMAT_RGBA8 UINT32_C(1)
#define AGX_FORMAT_BGRA8 UINT32_C(2)
/* Bits of color; without any an image is in sRGB with straight alpha. */
#define AGX_COLOR_LINEAR UINT32_C(1)
#define AGX_COLOR_OPAQUE UINT32_C(2)

typedef struct agx_image_desc_v1 {
    uint32_t struct_size;
    uint32_t width;
    uint32_t height;
    uint32_t format;
    uint32_t color;
} agx_image_desc_v1;

#if defined(__cplusplus) && __cplusplus >= 201103L
static_assert(sizeof(agx_image_desc_v1) == 20, "AGX image descriptor ABI");
static_assert(alignof(agx_image_desc_v1) == 4, "AGX image descriptor alignment");
#elif defined(__STDC_VERSION__) && __STDC_VERSION__ >= 201112L
_Static_assert(sizeof(agx_image_desc_v1) == 20, "AGX image descriptor ABI");
_Static_assert(_Alignof(agx_image_desc_v1) == 4, "AGX image descriptor alignment");
#endif
#endif
