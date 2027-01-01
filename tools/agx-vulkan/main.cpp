// Linux host adapter for the AGX reference scenes. Uses the system Vulkan loader.
// Inputs are trusted local build products. Never load shaders from applications here.
#include <algorithm>
#include <array>
#include <cstring>
#include <fstream>
#include <iostream>
#include <stdexcept>
#include <string>
#include <vector>
#include <vulkan/vulkan.h>
#include "adapter.hpp"

using namespace std;
static void require(bool ok, const string &message) {
    if (!ok)
        throw runtime_error(message);
}
static void check(VkResult status, const char *call) {
    if (status != VK_SUCCESS)
        throw runtime_error(string(call) + " returned " + to_string(status));
}
#define VK(call) check((call), #call)
template <class F> struct Cleanup {
    F f;
    ~Cleanup() { f(); }
};
template <class F> Cleanup(F) -> Cleanup<F>;
#define RELEASE(name, call)                                                                                  \
    Cleanup name {                                                                                           \
        [&] { call; }                                                                                        \
    }
template <class T, class F> vector<T> list(F get) {
    uint32_t n = 0;
    VK(get(&n, nullptr));
    vector<T> items(n);
    VK(get(&n, items.data()));
    items.resize(n);
    return items;
}
static vector<uint32_t> words(const string &name) {
    ifstream f(name, ios::binary | ios::ate);
    auto n = f.tellg();
    require(n > 0 && n <= 1 << 20 && n % 4 == 0, "Bad input " + name);
    vector<uint32_t> data(n / 4);
    f.seekg(0);
    require(bool(f.read(reinterpret_cast<char *>(data.data()), n)), "Short read " + name);
    return data;
}
struct Context {
    VkPhysicalDevice physical;
    VkDevice device;
    VkQueue queue;
    uint32_t family;
    VkSurfaceKHR surface;
    uint32_t api;
};
struct Buffer {
    VkDevice device;
    VkBuffer buffer{};
    VkDeviceMemory memory{};
    void *mapped{};
    Buffer(const Buffer &) = delete;
    Buffer &operator=(const Buffer &) = delete;
    Buffer(const Context &c, VkDeviceSize bytes, VkBufferUsageFlags usage) : device(c.device) {
        VkBufferCreateInfo info{VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO};
        info.size = bytes;
        info.usage = usage;
        VK(vkCreateBuffer(device, &info, nullptr, &buffer));
        try {
            VkMemoryRequirements req;
            vkGetBufferMemoryRequirements(device, buffer, &req);
            VkPhysicalDeviceMemoryProperties props;
            vkGetPhysicalDeviceMemoryProperties(c.physical, &props);
            constexpr auto flags = VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT;
            uint32_t i = 0;
            while (i < props.memoryTypeCount && (!(req.memoryTypeBits & (1u << i)) ||
                                                 (props.memoryTypes[i].propertyFlags & flags) != flags))
                ++i;
            require(i < props.memoryTypeCount, "No compatible coherent host memory");
            VkMemoryAllocateInfo alloc{VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO};
            alloc.allocationSize = req.size;
            alloc.memoryTypeIndex = i;
            VK(vkAllocateMemory(device, &alloc, nullptr, &memory));
            VK(vkBindBufferMemory(device, buffer, memory, 0));
            VK(vkMapMemory(device, memory, 0, bytes, 0, &mapped));
        } catch (...) {
            release();
            throw;
        }
    }
    void release() {
        if (mapped)
            vkUnmapMemory(device, memory);
        vkDestroyBuffer(device, buffer, nullptr);
        if (memory)
            vkFreeMemory(device, memory, nullptr);
    }
    ~Buffer() { release(); }
};

static VkShaderModule shader(VkDevice d, const string &suffix) {
    auto data = words("scene." + suffix + ".spv");
    VkShaderModuleCreateInfo info{VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO};
    info.codeSize = data.size() * 4;
    info.pCode = data.data();
    VkShaderModule mod;
    VK(vkCreateShaderModule(d, &info, nullptr, &mod));
    return mod;
}

static void frame(const Context &c, unsigned id) {
    auto d = c.device;
    auto scene = words(to_string(id) + ".bin");
    auto expected = words(to_string(id) + ".rgba");
    require(scene.size() == 17 && scene[0] == (id ? 96u : 64u) && scene[1] == 64, "Invalid AGX scene");
    VkExtent2D extent{scene[0], scene[1]};
    require(expected.size() == extent.width * extent.height, "Reference dimensions");
    for (size_t i = 11; i < 17; ++i)
        require(scene[i] < 4, "Bad vertex index");
    // Real drivers do not necessarily expose VK_EXT_headless_surface. Offscreen
    // mode exercises the same compute, graphics and readback, not presentation.
    const bool wsi = c.surface != VK_NULL_HANDLE;
    VkFormat format = VK_FORMAT_R8G8B8A8_UNORM;
    VkDeviceMemory targetMemory = VK_NULL_HANDLE;
    RELEASE(freeTargetMemory, if (targetMemory) vkFreeMemory(d, targetMemory, nullptr));
    VkImage image = VK_NULL_HANDLE;
    RELEASE(dropTarget, if (!wsi && image) vkDestroyImage(d, image, nullptr));
    VkSwapchainKHR chain = VK_NULL_HANDLE;
    RELEASE(dropChain, if (chain) vkDestroySwapchainKHR(d, chain, nullptr));
    VkSemaphore ready = VK_NULL_HANDLE, done = VK_NULL_HANDLE;
    RELEASE(dropReady, if (ready) vkDestroySemaphore(d, ready, nullptr));
    RELEASE(dropDone, if (done) vkDestroySemaphore(d, done, nullptr));
    uint32_t index = 0;
    if (wsi) {
        VkSurfaceCapabilitiesKHR caps;
        VK(vkGetPhysicalDeviceSurfaceCapabilitiesKHR(c.physical, c.surface, &caps));
        auto formats = list<VkSurfaceFormatKHR>(
            [&](auto n, auto p) { return vkGetPhysicalDeviceSurfaceFormatsKHR(c.physical, c.surface, n, p); });
        auto fmt = find_if(formats.begin(), formats.end(), [](auto f) {
            return f.format == VK_FORMAT_R8G8B8A8_UNORM || f.format == VK_FORMAT_B8G8R8A8_UNORM;
        });
        require(fmt != formats.end(), "No 8-bit UNORM surface format");
        VkSwapchainCreateInfoKHR swap{VK_STRUCTURE_TYPE_SWAPCHAIN_CREATE_INFO_KHR};
        swap.surface = c.surface;
        swap.minImageCount = max(2u, caps.minImageCount);
        if (caps.maxImageCount)
            swap.minImageCount = min(swap.minImageCount, caps.maxImageCount);
        format = fmt->format;
        swap.imageFormat = format;
        swap.imageColorSpace = fmt->colorSpace;
        swap.imageExtent = extent;
        swap.imageArrayLayers = 1;
        swap.imageUsage = VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT;
        swap.preTransform = caps.currentTransform;
        swap.compositeAlpha = VK_COMPOSITE_ALPHA_OPAQUE_BIT_KHR;
        swap.presentMode = VK_PRESENT_MODE_FIFO_KHR;
        require((caps.supportedUsageFlags & swap.imageUsage) == swap.imageUsage &&
                    (caps.supportedCompositeAlpha & swap.compositeAlpha) &&
                    extent.width >= caps.minImageExtent.width && extent.width <= caps.maxImageExtent.width &&
                    extent.height >= caps.minImageExtent.height && extent.height <= caps.maxImageExtent.height &&
                    (caps.currentExtent.width == UINT32_MAX ||
                     (caps.currentExtent.width == extent.width && caps.currentExtent.height == extent.height)),
                "Unsupported surface capabilities");
        VK(vkCreateSwapchainKHR(d, &swap, nullptr, &chain));
        auto images = list<VkImage>([&](auto n, auto p) { return vkGetSwapchainImagesKHR(d, chain, n, p); });
        VkSemaphoreCreateInfo sem{VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO};
        VK(vkCreateSemaphore(d, &sem, nullptr, &ready));
        VK(vkCreateSemaphore(d, &sem, nullptr, &done));
        VK(vkAcquireNextImageKHR(d, chain, 10000000000ull, ready, VK_NULL_HANDLE, &index));
        image = images.at(index);
    } else {
        VkFormatProperties fp;
        vkGetPhysicalDeviceFormatProperties(c.physical, format, &fp);
        constexpr auto required = VK_FORMAT_FEATURE_COLOR_ATTACHMENT_BIT | VK_FORMAT_FEATURE_TRANSFER_SRC_BIT;
        require((fp.optimalTilingFeatures & required) == required, "No offscreen color/readback format");
        VkImageCreateInfo target{VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO};
        target.imageType = VK_IMAGE_TYPE_2D;
        target.format = format;
        target.extent = {extent.width, extent.height, 1};
        target.mipLevels = target.arrayLayers = 1;
        target.samples = VK_SAMPLE_COUNT_1_BIT;
        target.tiling = VK_IMAGE_TILING_OPTIMAL;
        target.usage = VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT;
        VK(vkCreateImage(d, &target, nullptr, &image));
        VkMemoryRequirements req;
        VkPhysicalDeviceMemoryProperties props;
        vkGetImageMemoryRequirements(d, image, &req);
        vkGetPhysicalDeviceMemoryProperties(c.physical, &props);
        uint32_t type = 0;
        while (type < props.memoryTypeCount &&
               (!(req.memoryTypeBits & (1u << type)) ||
                !(props.memoryTypes[type].propertyFlags & VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT)))
            ++type;
        require(type < props.memoryTypeCount, "No device-local offscreen memory");
        VkMemoryAllocateInfo alloc{VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO};
        alloc.allocationSize = req.size;
        alloc.memoryTypeIndex = type;
        VK(vkAllocateMemory(d, &alloc, nullptr, &targetMemory));
        VK(vkBindImageMemory(d, image, targetMemory, 0));
    }
    VkImageViewCreateInfo viewInfo{VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO};
    viewInfo.image = image;
    viewInfo.viewType = VK_IMAGE_VIEW_TYPE_2D;
    viewInfo.format = format;
    viewInfo.subresourceRange = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1};
    VkImageView view;
    VK(vkCreateImageView(d, &viewInfo, nullptr, &view));
    RELEASE(dropView, vkDestroyImageView(d, view, nullptr));

    Buffer geometry(c, 56, VK_BUFFER_USAGE_VERTEX_BUFFER_BIT | VK_BUFFER_USAGE_INDEX_BUFFER_BIT);
    memcpy(geometry.mapped, scene.data() + 3, 56);
    Buffer result(c, expected.size() * 4, VK_BUFFER_USAGE_TRANSFER_DST_BIT);
    VkImageCreateInfo textureInfo{VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO};
    textureInfo.imageType = VK_IMAGE_TYPE_2D;
    textureInfo.extent = {2, 2, 1};
    textureInfo.format = VK_FORMAT_R8G8B8A8_UNORM;
    textureInfo.mipLevels = textureInfo.arrayLayers = 1;
    textureInfo.samples = VK_SAMPLE_COUNT_1_BIT;
    textureInfo.usage = VK_IMAGE_USAGE_STORAGE_BIT | VK_IMAGE_USAGE_SAMPLED_BIT;
    VkFormatProperties formatProps;
    vkGetPhysicalDeviceFormatProperties(c.physical, textureInfo.format, &formatProps);
    constexpr auto needed = VK_FORMAT_FEATURE_STORAGE_IMAGE_BIT | VK_FORMAT_FEATURE_SAMPLED_IMAGE_BIT;
    require((formatProps.optimalTilingFeatures & needed) == needed, "Unsupported storage texture");
    VkDeviceMemory local = VK_NULL_HANDLE;
    RELEASE(freeLocal, vkFreeMemory(d, local, nullptr));
    VkImage texture;
    VK(vkCreateImage(d, &textureInfo, nullptr, &texture));
    RELEASE(dropTexture, vkDestroyImage(d, texture, nullptr));
    VkMemoryRequirements req;
    vkGetImageMemoryRequirements(d, texture, &req);
    VkPhysicalDeviceMemoryProperties props;
    vkGetPhysicalDeviceMemoryProperties(c.physical, &props);
    uint32_t type = 0;
    while (type < props.memoryTypeCount &&
           (!(req.memoryTypeBits & (1u << type)) ||
            !(props.memoryTypes[type].propertyFlags & VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT)))
        ++type;
    require(type < props.memoryTypeCount, "No device-local texture memory");
    VkMemoryAllocateInfo alloc{VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO};
    alloc.memoryTypeIndex = type;
    alloc.allocationSize = req.size;
    VK(vkAllocateMemory(d, &alloc, nullptr, &local));
    VK(vkBindImageMemory(d, texture, local, 0));
    VkImageViewCreateInfo sampleView = viewInfo;
    sampleView.image = texture;
    sampleView.format = textureInfo.format;
    VkImageView texView;
    VK(vkCreateImageView(d, &sampleView, nullptr, &texView));
    RELEASE(dropTexView, vkDestroyImageView(d, texView, nullptr));
    VkSamplerCreateInfo samplerInfo{VK_STRUCTURE_TYPE_SAMPLER_CREATE_INFO};
    samplerInfo.addressModeU = samplerInfo.addressModeV = samplerInfo.addressModeW =
        VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE;
    VkSampler sampler;
    VK(vkCreateSampler(d, &samplerInfo, nullptr, &sampler));
    RELEASE(dropSampler, vkDestroySampler(d, sampler, nullptr));
    VkDescriptorSetLayoutBinding bindings[] = {
        {0, VK_DESCRIPTOR_TYPE_STORAGE_IMAGE, 1, VK_SHADER_STAGE_COMPUTE_BIT, nullptr},
        {1, VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, 1, VK_SHADER_STAGE_FRAGMENT_BIT, nullptr}};
    VkDescriptorSetLayoutCreateInfo layoutInfo{VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO};
    layoutInfo.bindingCount = 2;
    layoutInfo.pBindings = bindings;
    VkDescriptorSetLayout setLayout;
    VK(vkCreateDescriptorSetLayout(d, &layoutInfo, nullptr, &setLayout));
    RELEASE(dropSetLayout, vkDestroyDescriptorSetLayout(d, setLayout, nullptr));
    VkDescriptorPoolSize sizes[] = {{bindings[0].descriptorType, 1}, {bindings[1].descriptorType, 1}};
    VkDescriptorPoolCreateInfo desc{VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO};
    desc.maxSets = 1;
    desc.poolSizeCount = 2;
    desc.pPoolSizes = sizes;
    VkDescriptorPool pool;
    VK(vkCreateDescriptorPool(d, &desc, nullptr, &pool));
    RELEASE(dropPool, vkDestroyDescriptorPool(d, pool, nullptr));
    VkDescriptorSetAllocateInfo allocate{VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO};
    allocate.descriptorPool = pool;
    allocate.descriptorSetCount = 1;
    allocate.pSetLayouts = &setLayout;
    VkDescriptorSet set;
    VK(vkAllocateDescriptorSets(d, &allocate, &set));
    VkDescriptorImageInfo descriptors[] = {{VK_NULL_HANDLE, texView, VK_IMAGE_LAYOUT_GENERAL},
                                           {sampler, texView, VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL}};
    for (unsigned i = 0; i < 2; ++i) {
        VkWriteDescriptorSet write{VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET};
        write.dstSet = set;
        write.dstBinding = i;
        write.descriptorCount = 1;
        write.descriptorType = bindings[i].descriptorType;
        write.pImageInfo = &descriptors[i];
        vkUpdateDescriptorSets(d, 1, &write, 0, nullptr);
    }
    VkPushConstantRange push{VK_SHADER_STAGE_VERTEX_BIT | VK_SHADER_STAGE_COMPUTE_BIT, 0, 12};
    VkPipelineLayoutCreateInfo pl{VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO};
    pl.setLayoutCount = 1;
    pl.pSetLayouts = &setLayout;
    pl.pushConstantRangeCount = 1;
    pl.pPushConstantRanges = &push;
    VkPipelineLayout layout;
    VK(vkCreatePipelineLayout(d, &pl, nullptr, &layout));
    RELEASE(dropLayout, vkDestroyPipelineLayout(d, layout, nullptr));
    auto comp = shader(d, "comp");
    RELEASE(dropComp, vkDestroyShaderModule(d, comp, nullptr));
    auto vert = shader(d, "vert");
    RELEASE(dropVert, vkDestroyShaderModule(d, vert, nullptr));
    auto frag = shader(d, "frag");
    RELEASE(dropFrag, vkDestroyShaderModule(d, frag, nullptr));
    auto stage = [](VkShaderStageFlagBits flag, VkShaderModule m) {
        VkPipelineShaderStageCreateInfo s{VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO};
        s.stage = flag;
        s.module = m;
        s.pName = "main";
        return s;
    };
    VkComputePipelineCreateInfo cp{VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO};
    cp.layout = layout;
    cp.stage = stage(VK_SHADER_STAGE_COMPUTE_BIT, comp);
    VkPipeline compute;
    VK(vkCreateComputePipelines(d, VK_NULL_HANDLE, 1, &cp, nullptr, &compute));
    RELEASE(dropCompute, vkDestroyPipeline(d, compute, nullptr));
    VkPipelineShaderStageCreateInfo stages[] = {stage(VK_SHADER_STAGE_VERTEX_BIT, vert),
                                                stage(VK_SHADER_STAGE_FRAGMENT_BIT, frag)};
    VkVertexInputBindingDescription vb{0, 8, VK_VERTEX_INPUT_RATE_VERTEX};
    VkVertexInputAttributeDescription attr{0, 0, VK_FORMAT_R32G32_SINT, 0};
    VkPipelineVertexInputStateCreateInfo vi{VK_STRUCTURE_TYPE_PIPELINE_VERTEX_INPUT_STATE_CREATE_INFO};
    vi.vertexBindingDescriptionCount = 1;
    vi.pVertexBindingDescriptions = &vb;
    vi.vertexAttributeDescriptionCount = 1;
    vi.pVertexAttributeDescriptions = &attr;
    VkPipelineInputAssemblyStateCreateInfo ia{VK_STRUCTURE_TYPE_PIPELINE_INPUT_ASSEMBLY_STATE_CREATE_INFO};
    ia.topology = VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST;
    VkViewport viewport{0, 0, float(extent.width), float(extent.height), 0, 1};
    VkRect2D rect{{0, 0}, extent};
    VkPipelineViewportStateCreateInfo vp{VK_STRUCTURE_TYPE_PIPELINE_VIEWPORT_STATE_CREATE_INFO};
    vp.viewportCount = 1;
    vp.pViewports = &viewport;
    vp.scissorCount = 1;
    vp.pScissors = &rect;
    VkPipelineRasterizationStateCreateInfo raster{VK_STRUCTURE_TYPE_PIPELINE_RASTERIZATION_STATE_CREATE_INFO};
    raster.lineWidth = 1;
    VkPipelineMultisampleStateCreateInfo ms{VK_STRUCTURE_TYPE_PIPELINE_MULTISAMPLE_STATE_CREATE_INFO};
    ms.rasterizationSamples = VK_SAMPLE_COUNT_1_BIT;
    VkPipelineColorBlendAttachmentState ba{};
    ba.colorWriteMask = 15;
    VkPipelineColorBlendStateCreateInfo blend{VK_STRUCTURE_TYPE_PIPELINE_COLOR_BLEND_STATE_CREATE_INFO};
    blend.attachmentCount = 1;
    blend.pAttachments = &ba;
    VkPipelineRenderingCreateInfo rendering{VK_STRUCTURE_TYPE_PIPELINE_RENDERING_CREATE_INFO};
    rendering.colorAttachmentCount = 1;
    rendering.pColorAttachmentFormats = &format;
    VkGraphicsPipelineCreateInfo gp{VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO};
    gp.pNext = &rendering;
    gp.layout = layout;
    gp.stageCount = 2;
    gp.pStages = stages;
    gp.pVertexInputState = &vi;
    gp.pInputAssemblyState = &ia;
    gp.pViewportState = &vp;
    gp.pRasterizationState = &raster;
    gp.pMultisampleState = &ms;
    gp.pColorBlendState = &blend;
    VkPipeline graphics;
    VK(vkCreateGraphicsPipelines(d, VK_NULL_HANDLE, 1, &gp, nullptr, &graphics));
    RELEASE(dropGraphics, vkDestroyPipeline(d, graphics, nullptr));

    VkCommandPoolCreateInfo pci{VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO};
    pci.queueFamilyIndex = c.family;
    VkCommandPool commands;
    VK(vkCreateCommandPool(d, &pci, nullptr, &commands));
    RELEASE(dropCommands, vkDestroyCommandPool(d, commands, nullptr));
    VkCommandBufferAllocateInfo ai{VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO};
    ai.commandPool = commands;
    ai.commandBufferCount = 1;
    VkCommandBuffer cmd;
    VK(vkAllocateCommandBuffers(d, &ai, &cmd));
    VkCommandBufferBeginInfo begin{VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO};
    begin.flags = VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT;
    VK(vkBeginCommandBuffer(cmd, &begin));
    auto transition = [&](VkImage target, VkImageLayout old, VkImageLayout next, VkPipelineStageFlags src,
                          VkAccessFlags srcAccess, VkPipelineStageFlags dst, VkAccessFlags dstAccess) {
        VkImageMemoryBarrier barrier{VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER};
        barrier.image = target;
        barrier.subresourceRange = viewInfo.subresourceRange;
        barrier.srcQueueFamilyIndex = barrier.dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED;
        barrier.oldLayout = old;
        barrier.newLayout = next;
        barrier.srcAccessMask = srcAccess;
        barrier.dstAccessMask = dstAccess;
        vkCmdPipelineBarrier(cmd, src, dst, 0, 0, nullptr, 0, nullptr, 1, &barrier);
    };
    vkCmdPushConstants(cmd, layout, push.stageFlags, 0, 12, scene.data());
    vkCmdBindPipeline(cmd, VK_PIPELINE_BIND_POINT_COMPUTE, compute);
    vkCmdBindDescriptorSets(cmd, VK_PIPELINE_BIND_POINT_COMPUTE, layout, 0, 1, &set, 0, nullptr);
    transition(texture, VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_GENERAL, VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT,
               0, VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT, VK_ACCESS_SHADER_WRITE_BIT);
    vkCmdDispatch(cmd, 1, 1, 1);
    transition(texture, VK_IMAGE_LAYOUT_GENERAL, VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL,
               VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT, VK_ACCESS_SHADER_WRITE_BIT,
               VK_PIPELINE_STAGE_FRAGMENT_SHADER_BIT, VK_ACCESS_SHADER_READ_BIT);
    VkMemoryBarrier memory{VK_STRUCTURE_TYPE_MEMORY_BARRIER};
    transition(image, VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL,
               VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT, 0, VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT,
               VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT);
    VkRenderingAttachmentInfo color{VK_STRUCTURE_TYPE_RENDERING_ATTACHMENT_INFO};
    color.imageView = view;
    color.imageLayout = VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL;
    color.loadOp = VK_ATTACHMENT_LOAD_OP_CLEAR;
    color.storeOp = VK_ATTACHMENT_STORE_OP_STORE;
    color.clearValue.color.float32[3] = 1;
    VkRenderingInfo ri{VK_STRUCTURE_TYPE_RENDERING_INFO};
    ri.renderArea = rect;
    ri.layerCount = 1;
    ri.colorAttachmentCount = 1;
    ri.pColorAttachments = &color;
    vkCmdBeginRendering(cmd, &ri);
    vkCmdBindPipeline(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, graphics);
    vkCmdBindDescriptorSets(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, layout, 0, 1, &set, 0, nullptr);
    VkDeviceSize offset = 0;
    vkCmdBindVertexBuffers(cmd, 0, 1, &geometry.buffer, &offset);
    if (c.api >= VK_API_VERSION_1_4) {
        auto bind =
            reinterpret_cast<PFN_vkCmdBindIndexBuffer2>(vkGetDeviceProcAddr(d, "vkCmdBindIndexBuffer2"));
        require(bind, "Missing Vulkan 1.4 index binding");
        bind(cmd, geometry.buffer, 32, 24, VK_INDEX_TYPE_UINT32);
    } else {
        vkCmdBindIndexBuffer(cmd, geometry.buffer, 32, VK_INDEX_TYPE_UINT32);
    }
    vkCmdDrawIndexed(cmd, 6, 1, 0, 0, 0);
    vkCmdEndRendering(cmd);
    transition(image, color.imageLayout, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
               VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT, VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT,
               VK_PIPELINE_STAGE_TRANSFER_BIT, VK_ACCESS_TRANSFER_READ_BIT);
    VkBufferImageCopy copy{};
    copy.imageSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1};
    copy.imageExtent = {extent.width, extent.height, 1};
    vkCmdCopyImageToBuffer(cmd, image, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, result.buffer, 1, &copy);
    memory.srcAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT;
    memory.dstAccessMask = VK_ACCESS_HOST_READ_BIT;
    vkCmdPipelineBarrier(cmd, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_HOST_BIT, 0, 1, &memory, 0,
                         nullptr, 0, nullptr);
    if (wsi) transition(image, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, VK_IMAGE_LAYOUT_PRESENT_SRC_KHR,
               VK_PIPELINE_STAGE_TRANSFER_BIT, VK_ACCESS_TRANSFER_READ_BIT,
               VK_PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT, 0);
    VK(vkEndCommandBuffer(cmd));
    VkFenceCreateInfo fi{VK_STRUCTURE_TYPE_FENCE_CREATE_INFO};
    VkFence fence;
    VK(vkCreateFence(d, &fi, nullptr, &fence));
    RELEASE(dropFence, vkDestroyFence(d, fence, nullptr));
    VkPipelineStageFlags wait = VK_PIPELINE_STAGE_ALL_COMMANDS_BIT;
    VkSubmitInfo submit{VK_STRUCTURE_TYPE_SUBMIT_INFO};
    if (wsi) {
        submit.waitSemaphoreCount = 1;
        submit.pWaitSemaphores = &ready;
        submit.pWaitDstStageMask = &wait;
    }
    submit.commandBufferCount = 1;
    submit.pCommandBuffers = &cmd;
    if (wsi) {
        submit.signalSemaphoreCount = 1;
        submit.pSignalSemaphores = &done;
    }
    VK(vkQueueSubmit(c.queue, 1, &submit, fence));
    RELEASE(drain, (void)vkDeviceWaitIdle(d));
    if (wsi) {
        VkPresentInfoKHR present{VK_STRUCTURE_TYPE_PRESENT_INFO_KHR};
        present.waitSemaphoreCount = 1;
        present.pWaitSemaphores = &done;
        present.swapchainCount = 1;
        present.pSwapchains = &chain;
        present.pImageIndices = &index;
        VK(vkQueuePresentKHR(c.queue, &present));
    }
    VK(vkWaitForFences(d, 1, &fence, VK_TRUE, 10000000000ull));
    VK(vkQueueWaitIdle(c.queue));
    auto bytes = static_cast<unsigned char *>(result.mapped);
    if (format == VK_FORMAT_B8G8R8A8_UNORM)
        for (size_t i = 0; i < expected.size(); ++i)
            std::swap(bytes[i * 4], bytes[i * 4 + 2]);
    require(memcmp(bytes, expected.data(), expected.size() * 4) == 0, "Vulkan pixels differ from AGX");
    ofstream output(to_string(id) + ".readback", ios::binary);
    output.write(reinterpret_cast<const char *>(bytes), expected.size() * 4);
    output.close();
    require(bool(output), "Cannot save readback");
    cout << (wsi ? "presented " : "rendered offscreen ") << extent.width << "x" << extent.height << " with " << expected.size()
         << " matching pixels\n";
}

int main(int argc, char **argv) try {
    require(argc == 3 || argc == 4, "usage: agx-vk 1.3|1.4 any|intel|amd|nvidia|mtt|cpu [wsi|offscreen]");
    string version = argv[1], requested = argv[2];
    require(version == "1.3" || version == "1.4", "Unknown API version");
    require(agx_host::valid(requested), "Unknown adapter");
    string mode = argc == 4 ? argv[3] : "wsi";
    require(mode == "wsi" || mode == "offscreen", "Unknown output mode");
    const bool wsi = mode == "wsi";
    const uint32_t api = version == "1.3" ? VK_API_VERSION_1_3 : VK_MAKE_API_VERSION(0, 1, 4, 0);
    uint32_t loader;
    VK(vkEnumerateInstanceVersion(&loader));
    require(loader >= api, "Vulkan loader too old");
    VkApplicationInfo app{VK_STRUCTURE_TYPE_APPLICATION_INFO};
    app.pApplicationName = "AGX reference";
    app.apiVersion = api;
    const char *extensions[] = {VK_KHR_SURFACE_EXTENSION_NAME, VK_EXT_HEADLESS_SURFACE_EXTENSION_NAME};
    VkInstanceCreateInfo info{VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO};
    info.pApplicationInfo = &app;
    if (wsi) {
        info.enabledExtensionCount = 2;
        info.ppEnabledExtensionNames = extensions;
    }
    VkInstance instance;
    VK(vkCreateInstance(&info, nullptr, &instance));
    RELEASE(dropInstance, vkDestroyInstance(instance, nullptr));
    VkSurfaceKHR surface = VK_NULL_HANDLE;
    RELEASE(dropSurface, if (surface) vkDestroySurfaceKHR(instance, surface, nullptr));
    if (wsi) {
        auto createSurface = reinterpret_cast<PFN_vkCreateHeadlessSurfaceEXT>(
            vkGetInstanceProcAddr(instance, "vkCreateHeadlessSurfaceEXT"));
        require(createSurface, "Missing headless WSI");
        VkHeadlessSurfaceCreateInfoEXT headless{VK_STRUCTURE_TYPE_HEADLESS_SURFACE_CREATE_INFO_EXT};
        VK(createSurface(instance, &headless, nullptr, &surface));
    }
    auto devices =
        list<VkPhysicalDevice>([&](auto n, auto p) { return vkEnumeratePhysicalDevices(instance, n, p); });
    for (auto physical : devices) {
        VkPhysicalDeviceProperties prop;
        vkGetPhysicalDeviceProperties(physical, &prop);
        const bool gpu = prop.deviceType == VK_PHYSICAL_DEVICE_TYPE_INTEGRATED_GPU ||
                         prop.deviceType == VK_PHYSICAL_DEVICE_TYPE_DISCRETE_GPU;
        if (prop.apiVersion < api ||
            !agx_host::matches(requested, prop.vendorID, gpu, prop.deviceType == VK_PHYSICAL_DEVICE_TYPE_CPU))
            continue;
        VkPhysicalDeviceVulkan13Features features{VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_3_FEATURES};
        VkPhysicalDeviceFeatures2 supported{VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2};
        VkPhysicalDeviceVulkan14Features features14{VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_4_FEATURES};
        if (api >= VK_API_VERSION_1_4)
            features.pNext = &features14;
        supported.pNext = &features;
        vkGetPhysicalDeviceFeatures2(physical, &supported);
        if (!features.dynamicRendering || !features.maintenance4 ||
            (api >= VK_API_VERSION_1_4 && !features14.maintenance5))
            continue;
        auto ext = list<VkExtensionProperties>(
            [&](auto n, auto p) { return vkEnumerateDeviceExtensionProperties(physical, nullptr, n, p); });
        if (wsi && none_of(ext.begin(), ext.end(),
                    [](const auto &e) { return !strcmp(e.extensionName, VK_KHR_SWAPCHAIN_EXTENSION_NAME); }))
            continue;
        uint32_t count = 0;
        vkGetPhysicalDeviceQueueFamilyProperties(physical, &count, nullptr);
        vector<VkQueueFamilyProperties> families(count);
        vkGetPhysicalDeviceQueueFamilyProperties(physical, &count, families.data());
        for (uint32_t i = 0; i < count; ++i) {
            constexpr auto required = VK_QUEUE_GRAPHICS_BIT | VK_QUEUE_COMPUTE_BIT;
            if (!families[i].queueCount || (families[i].queueFlags & required) != required)
                continue;
            if (wsi) {
                VkBool32 presents;
                VK(vkGetPhysicalDeviceSurfaceSupportKHR(physical, i, surface, &presents));
                if (!presents) continue;
            }
            float priority = 1;
            VkDeviceQueueCreateInfo queue{VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO};
            queue.queueFamilyIndex = i;
            queue.queueCount = 1;
            queue.pQueuePriorities = &priority;
            VkPhysicalDeviceVulkan13Features enable{VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_3_FEATURES};
            VkPhysicalDeviceVulkan14Features enable14{VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_4_FEATURES};
            if (api >= VK_API_VERSION_1_4) {
                enable14.maintenance5 = VK_TRUE;
                enable.pNext = &enable14;
            }
            enable.dynamicRendering = VK_TRUE;
            enable.maintenance4 = VK_TRUE;
            const char *swap = VK_KHR_SWAPCHAIN_EXTENSION_NAME;
            VkDeviceCreateInfo dc{VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO};
            dc.pNext = &enable;
            dc.queueCreateInfoCount = 1;
            dc.pQueueCreateInfos = &queue;
            if (wsi) {
                dc.enabledExtensionCount = 1;
                dc.ppEnabledExtensionNames = &swap;
            }
            Context c{physical, VK_NULL_HANDLE, VK_NULL_HANDLE, i, surface, api};
            VK(vkCreateDevice(physical, &dc, nullptr, &c.device));
            RELEASE(dropDevice, vkDestroyDevice(c.device, nullptr));
            vkGetDeviceQueue(c.device, i, 0, &c.queue);
            cout << "Vulkan " << version << " device " << prop.deviceName << " vendor " << hex
                 << prop.vendorID << ":" << prop.deviceID << dec << " type " << prop.deviceType
                 << " driver " << prop.driverVersion << " mode " << mode << endl;
            frame(c, 0);
            frame(c, 1);
            return 0;
        }
    }
    throw runtime_error("No matching Vulkan device with required graphics/compute and output mode");
} catch (const exception &e) {
    cerr << e.what() << '\n';
    return 1;
}
