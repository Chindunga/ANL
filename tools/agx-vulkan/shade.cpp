// Runs a described compute or draw job on a Vulkan 1.3 device and leaves the bytes, for comparing with the AGX interpreter.
// Jobs and shaders are trusted local build products. One job a run; see gfx/examples/agx_vk_shaders.rs, which writes them.
#include <cstring>
#include <fstream>
#include <iostream>
#include <map>
#include <sstream>
#include <stdexcept>
#include <string>
#include <vector>
#include <vulkan/vulkan.h>

using namespace std;
static void require(bool ok, const string &message) {
    if (!ok) throw runtime_error(message);
}
#define VK(call)                                                                                             \
    do {                                                                                                     \
        VkResult r = (call);                                                                                 \
        require(r == VK_SUCCESS, string(#call) + " returned " + to_string(r));                               \
    } while (0)

static string dir;
static vector<char> file(const string &name) {
    ifstream f(dir + "/" + name, ios::binary | ios::ate);
    require(bool(f), "No " + name);
    vector<char> data(size_t(f.tellg()));
    f.seekg(0);
    f.read(data.data(), data.size());
    return data;
}

static VkInstance instance;
static VkPhysicalDevice physical;
static VkDevice device;
static VkQueue queue;
static VkCommandPool commands;
static uint32_t memory_type(uint32_t bits, VkMemoryPropertyFlags want) {
    VkPhysicalDeviceMemoryProperties p;
    vkGetPhysicalDeviceMemoryProperties(physical, &p);
    for (uint32_t i = 0; i < p.memoryTypeCount; i++)
        if ((bits >> i & 1) && (p.memoryTypes[i].propertyFlags & want) == want) return i;
    throw runtime_error("No memory type");
}
struct Buffer { VkBuffer buffer; VkDeviceMemory memory; size_t bytes; void *at; };
static Buffer make_buffer(size_t bytes, VkBufferUsageFlags usage, const vector<char> *data = nullptr) {
    Buffer b{};
    b.bytes = bytes;
    VkBufferCreateInfo i{VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO};
    i.size = bytes;
    i.usage = usage;
    VK(vkCreateBuffer(device, &i, nullptr, &b.buffer));
    VkMemoryRequirements r;
    vkGetBufferMemoryRequirements(device, b.buffer, &r);
    VkMemoryAllocateInfo a{VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO};
    a.allocationSize = r.size;
    a.memoryTypeIndex = memory_type(r.memoryTypeBits, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT);
    VK(vkAllocateMemory(device, &a, nullptr, &b.memory));
    VK(vkBindBufferMemory(device, b.buffer, b.memory, 0));
    VK(vkMapMemory(device, b.memory, 0, bytes, 0, &b.at));
    memset(b.at, 0, bytes);
    if (data) memcpy(b.at, data->data(), min(bytes, data->size()));
    return b;
}
struct Image { VkImage image; VkImageView view; uint32_t w, h, levels; };
static Image make_image(uint32_t w, uint32_t h, VkFormat format, VkImageUsageFlags usage, uint32_t samples = 1, uint32_t levels = 1) {
    Image m{};
    m.w = w;
    m.h = h;
    m.levels = levels;
    const VkImageAspectFlags parts = format == VK_FORMAT_D32_SFLOAT ? VK_IMAGE_ASPECT_DEPTH_BIT : format == VK_FORMAT_D32_SFLOAT_S8_UINT ? VK_IMAGE_ASPECT_DEPTH_BIT | VK_IMAGE_ASPECT_STENCIL_BIT : VK_IMAGE_ASPECT_COLOR_BIT;
    VkImageCreateInfo i{VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO};
    i.imageType = VK_IMAGE_TYPE_2D;
    i.format = format;
    i.extent = {w, h, 1};
    i.mipLevels = levels;
    i.arrayLayers = 1;
    i.samples = VkSampleCountFlagBits(samples);
    i.usage = usage | VK_IMAGE_USAGE_TRANSFER_SRC_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT;
    VK(vkCreateImage(device, &i, nullptr, &m.image));
    VkMemoryRequirements r;
    vkGetImageMemoryRequirements(device, m.image, &r);
    VkMemoryAllocateInfo a{VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO};
    a.allocationSize = r.size;
    a.memoryTypeIndex = memory_type(r.memoryTypeBits, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT);
    VkDeviceMemory memory;
    VK(vkAllocateMemory(device, &a, nullptr, &memory));
    VK(vkBindImageMemory(device, m.image, memory, 0));
    VkImageViewCreateInfo v{VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO};
    v.image = m.image;
    v.viewType = VK_IMAGE_VIEW_TYPE_2D;
    v.format = format;
    v.subresourceRange = {parts, 0, levels, 0, 1};
    VK(vkCreateImageView(device, &v, nullptr, &m.view));
    return m;
}
static void to_layout(VkCommandBuffer c, const Image &m, VkImageAspectFlags aspect, VkImageLayout from, VkImageLayout to) {
    VkImageMemoryBarrier b{VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER};
    b.srcAccessMask = b.dstAccessMask = VK_ACCESS_MEMORY_READ_BIT | VK_ACCESS_MEMORY_WRITE_BIT;
    b.oldLayout = from;
    b.newLayout = to;
    b.srcQueueFamilyIndex = b.dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED;
    b.image = m.image;
    b.subresourceRange = {aspect, 0, m.levels, 0, 1};
    vkCmdPipelineBarrier(c, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, 0, 0, nullptr, 0, nullptr, 1, &b);
}
static VkBufferImageCopy whole(const Image &m, VkImageAspectFlags aspect) {
    VkBufferImageCopy c{};
    c.imageSubresource = {aspect, 0, 0, 1};
    c.imageExtent = {m.w, m.h, 1};
    return c;
}
static VkShaderModule shader(const string &name) {
    auto code = file(name);
    require(code.size() % 4 == 0, "Bad shader");
    VkShaderModuleCreateInfo i{VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO};
    i.codeSize = code.size();
    i.pCode = reinterpret_cast<const uint32_t *>(code.data());
    VkShaderModule m;
    VK(vkCreateShaderModule(device, &i, nullptr, &m));
    return m;
}

struct Resource { uint32_t set, binding; VkDescriptorType type; Buffer buffer; Image image; VkSampler sampler; string out; bool storage; uint32_t pixel; };
struct Out { Buffer buffer; string name; };

int main(int argc, char **argv) try {
    require(argc == 3, "shade <directory> <job>");
    dir = argv[1];
    ifstream job(dir + "/" + argv[2]);
    require(bool(job), "No job");

    VkApplicationInfo app{VK_STRUCTURE_TYPE_APPLICATION_INFO};
    app.apiVersion = VK_API_VERSION_1_3;
    VkInstanceCreateInfo ii{VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO};
    ii.pApplicationInfo = &app;
    VK(vkCreateInstance(&ii, nullptr, &instance));
    uint32_t n = 1;
    VkResult found = vkEnumeratePhysicalDevices(instance, &n, &physical);
    require((found == VK_SUCCESS || found == VK_INCOMPLETE) && n == 1, "No Vulkan device");
    float priority = 1;
    VkDeviceQueueCreateInfo qi{VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO};
    qi.queueCount = 1;
    qi.pQueuePriorities = &priority;
    uint32_t families = 8;
    VkQueueFamilyProperties fp[8];
    vkGetPhysicalDeviceQueueFamilyProperties(physical, &families, fp);
    const VkQueueFlags both = VK_QUEUE_GRAPHICS_BIT | VK_QUEUE_COMPUTE_BIT;
    while (qi.queueFamilyIndex < families && (fp[qi.queueFamilyIndex].queueFlags & both) != both) qi.queueFamilyIndex++;
    require(qi.queueFamilyIndex < families, "No queue");
    VkPhysicalDeviceVulkan13Features f13{VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_3_FEATURES};
    f13.dynamicRendering = VK_TRUE;
    VkPhysicalDeviceShaderDrawParametersFeatures places{VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_SHADER_DRAW_PARAMETERS_FEATURES, &f13, VK_TRUE};
    VkPhysicalDeviceFeatures2 f2{VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2, &places, {}};
    f2.features.fragmentStoresAndAtomics = VK_TRUE;
    f2.features.independentBlend = VK_TRUE;
    f2.features.shaderStorageImageReadWithoutFormat = f2.features.shaderStorageImageWriteWithoutFormat = VK_TRUE;
    VkDeviceCreateInfo di{VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO, &f2};
    di.queueCreateInfoCount = 1;
    di.pQueueCreateInfos = &qi;
    VK(vkCreateDevice(physical, &di, nullptr, &device));
    vkGetDeviceQueue(device, qi.queueFamilyIndex, 0, &queue);
    VkCommandPoolCreateInfo ci{VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO};
    ci.queueFamilyIndex = qi.queueFamilyIndex;
    VK(vkCreateCommandPool(device, &ci, nullptr, &commands));
    VkCommandBufferAllocateInfo ai{VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO};
    ai.commandPool = commands;
    ai.commandBufferCount = 1;
    VkCommandBuffer c;
    VK(vkAllocateCommandBuffers(device, &ai, &c));
    VkCommandBufferBeginInfo begin{VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO};
    VK(vkBeginCommandBuffer(c, &begin));

    vector<Resource> resources;
    vector<char> push;
    vector<Out> outs;
    string vert, frag, comp, color_out, depth_out, stencil_out;
    uint32_t groups[3]{}, w = 0, h = 0;
    float clear[5]{0, 0, 0, 0, 1};
    vector<VkVertexInputBindingDescription> vertex_bindings;
    vector<VkVertexInputAttributeDescription> attributes;
    vector<Buffer> vertices;
    Buffer indices{};
    VkIndexType index_type = VK_INDEX_TYPE_UINT32;
    uint32_t count = 0, copies = 1, first = 0, first_copy = 0, topology = 0, cull = 0, front = 0, blend = 0;
    uint32_t marks = 0, samples = 1;
    VkStencilOpState faces[2]{};
    int32_t base = 0, compare = -1, depth_write = 0;
    VkViewport viewport{};
    VkRect2D scissor{};
    VkFormat format = VK_FORMAT_R8G8B8A8_UNORM;
    // What is drawn on beside the first image.
    struct Other { VkFormat format; VkClearColorValue clear; string out; Image image, many; };
    vector<Other> others;

    const VkSamplerAddressMode wraps[] = {VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE, VK_SAMPLER_ADDRESS_MODE_REPEAT, VK_SAMPLER_ADDRESS_MODE_MIRRORED_REPEAT, VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_BORDER};
    auto make_sampler = [&](istream &in) {
        uint32_t filter, wrap_x, wrap_y, between;
        in >> filter >> wrap_x >> wrap_y >> between;
        VkSamplerCreateInfo s{VK_STRUCTURE_TYPE_SAMPLER_CREATE_INFO};
        s.magFilter = s.minFilter = filter ? VK_FILTER_LINEAR : VK_FILTER_NEAREST;
        s.mipmapMode = between ? VK_SAMPLER_MIPMAP_MODE_LINEAR : VK_SAMPLER_MIPMAP_MODE_NEAREST;
        s.maxLod = VK_LOD_CLAMP_NONE;
        s.addressModeU = wraps[wrap_x & 3];
        s.addressModeV = wraps[wrap_y & 3];
        s.addressModeW = wraps[0];
        s.borderColor = VK_BORDER_COLOR_FLOAT_TRANSPARENT_BLACK;
        VkSampler out;
        VK(vkCreateSampler(device, &s, nullptr, &out));
        return out;
    };
    // How jobs name formats: 0 and 1 are bytes, red or blue first, as numbers or as light; 2 floats of 16 bits.
    auto format_of = [](uint32_t f, uint32_t light) {
        const VkFormat all[3][2] = {{VK_FORMAT_R8G8B8A8_UNORM, VK_FORMAT_R8G8B8A8_SRGB}, {VK_FORMAT_B8G8R8A8_UNORM, VK_FORMAT_B8G8R8A8_SRGB}, {VK_FORMAT_R16G16B16A16_SFLOAT, VK_FORMAT_R16G16B16A16_SFLOAT}};
        require(f < 3 && light < 2, "Unknown format");
        return all[f][light];
    };
    auto pixel = [](VkFormat f) { return f == VK_FORMAT_R16G16B16A16_SFLOAT ? 8u : 4u; };
    auto filled = [&](uint32_t w, uint32_t h, const string &name, VkImageUsageFlags usage, VkImageLayout to, VkFormat f) {
        // All sizes there are, one after the other.
        auto bytes = file(name);
        uint32_t levels = 0;
        for (size_t at = 0; at < bytes.size(); levels++) at += size_t(max(w >> levels, 1u)) * max(h >> levels, 1u) * pixel(f);
        Image m = make_image(w, h, f, usage, 1, levels);
        Buffer from = make_buffer(bytes.size(), VK_BUFFER_USAGE_TRANSFER_SRC_BIT, &bytes);
        to_layout(c, m, VK_IMAGE_ASPECT_COLOR_BIT, VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL);
        auto copy = whole(m, VK_IMAGE_ASPECT_COLOR_BIT);
        for (uint32_t n = 0; n < levels; n++) {
            copy.imageSubresource.mipLevel = n;
            copy.imageExtent = {max(w >> n, 1u), max(h >> n, 1u), 1};
            vkCmdCopyBufferToImage(c, from.buffer, m.image, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, 1, &copy);
            copy.bufferOffset += VkDeviceSize(copy.imageExtent.width) * copy.imageExtent.height * pixel(f);
        }
        to_layout(c, m, VK_IMAGE_ASPECT_COLOR_BIT, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, to);
        return m;
    };

    for (string line; getline(job, line);) {
        istringstream in(line);
        string what, name;
        if (!(in >> what)) continue;
        Resource r{};
        if (what == "compute") in >> comp >> groups[0] >> groups[1] >> groups[2];
        else if (what == "render") { in >> vert >> frag >> w >> h >> color_out >> depth_out; scissor.extent = {w, h}; viewport = {0, 0, float(w), float(h), 0, 1}; }
        else if (what == "clear") for (float &v : clear) in >> v;
        else if (what == "push") { in >> name; push = file(name); }
        else if (what == "buffer") {
            string out;
            uint32_t uniform;
            in >> r.set >> r.binding >> uniform >> name >> out;
            auto bytes = file(name);
            r.type = uniform ? VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER : VK_DESCRIPTOR_TYPE_STORAGE_BUFFER;
            r.buffer = make_buffer(bytes.size(), uniform ? VK_BUFFER_USAGE_UNIFORM_BUFFER_BIT : VK_BUFFER_USAGE_STORAGE_BUFFER_BIT, &bytes);
            if (out != "-") outs.push_back({r.buffer, out});
            resources.push_back(r);
        } else if (what == "texture") {
            uint32_t w, h, f, srgb, combined;
            in >> r.set >> r.binding >> w >> h >> name >> f >> srgb >> combined;
            r.image = filled(w, h, name, VK_IMAGE_USAGE_SAMPLED_BIT, VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL, format_of(f, srgb));
            r.type = combined ? VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER : VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE;
            if (combined) r.sampler = make_sampler(in);
            resources.push_back(r);
        } else if (what == "sampler") {
            in >> r.set >> r.binding;
            r.type = VK_DESCRIPTOR_TYPE_SAMPLER;
            r.sampler = make_sampler(in);
            resources.push_back(r);
        } else if (what == "image") {
            uint32_t w, h, f;
            in >> r.set >> r.binding >> w >> h >> name >> f >> r.out;
            r.image = filled(w, h, name, VK_IMAGE_USAGE_STORAGE_BIT, VK_IMAGE_LAYOUT_GENERAL, format_of(f, 0));
            r.pixel = pixel(format_of(f, 0));
            r.type = VK_DESCRIPTOR_TYPE_STORAGE_IMAGE;
            r.storage = true;
            resources.push_back(r);
        } else if (what == "vertices") {
            uint32_t stride, copy;
            in >> stride >> copy >> name;
            auto bytes = file(name);
            vertex_bindings.push_back({uint32_t(vertices.size()), stride, copy ? VK_VERTEX_INPUT_RATE_INSTANCE : VK_VERTEX_INPUT_RATE_VERTEX});
            vertices.push_back(make_buffer(bytes.size(), VK_BUFFER_USAGE_VERTEX_BUFFER_BIT, &bytes));
        } else if (what == "attribute") {
            uint32_t location, binding, f, offset;
            in >> location >> binding >> f >> offset;
            attributes.push_back({location, binding, VkFormat(f), offset});
        } else if (what == "indices") {
            uint32_t bits;
            in >> bits >> name;
            auto bytes = file(name);
            index_type = bits == 16 ? VK_INDEX_TYPE_UINT16 : VK_INDEX_TYPE_UINT32;
            indices = make_buffer(bytes.size(), VK_BUFFER_USAGE_INDEX_BUFFER_BIT, &bytes);
        } else if (what == "draw") in >> count >> copies >> first >> base >> first_copy;
        else if (what == "state") in >> topology >> cull >> front >> compare >> depth_write >> blend;
        else if (what == "stencil") {
            uint32_t mark, read, write;
            in >> stencil_out >> marks >> mark >> read >> write;
            for (auto &f : faces) {
                uint32_t v[4];
                for (auto &n : v) in >> n;
                f = {VkStencilOp(v[0]), VkStencilOp(v[1]), VkStencilOp(v[2]), VkCompareOp(v[3]), read, write, mark};
            }
        }
        else if (what == "samples") in >> samples;
        else if (what == "format") { uint32_t f, light; in >> f >> light; format = format_of(f, light); }
        else if (what == "other") {
            uint32_t f, light;
            Other o{};
            in >> f >> light;
            for (auto &v : o.clear.float32) in >> v;
            in >> o.out;
            o.format = format_of(f, light);
            others.push_back(o);
        }
        else if (what == "viewport") in >> viewport.x >> viewport.y >> viewport.width >> viewport.height >> viewport.minDepth >> viewport.maxDepth;
        else if (what == "scissor") in >> scissor.offset.x >> scissor.offset.y >> scissor.extent.width >> scissor.extent.height;
        else throw runtime_error("What is " + what);
        require(!in.fail(), "Bad line: " + line);
    }

    // Descriptors.
    const VkShaderStageFlags stages = comp.empty() ? VK_SHADER_STAGE_VERTEX_BIT | VK_SHADER_STAGE_FRAGMENT_BIT : VK_SHADER_STAGE_COMPUTE_BIT;
    vector<VkDescriptorPoolSize> sizes;
    for (auto &r : resources) sizes.push_back({r.type, 1});
    VkDescriptorPoolCreateInfo pi{VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO};
    pi.maxSets = 4;
    if (sizes.empty()) sizes.push_back({VK_DESCRIPTOR_TYPE_SAMPLER, 1});
    pi.poolSizeCount = uint32_t(sizes.size());
    pi.pPoolSizes = sizes.data();
    VkDescriptorPool pool;
    VK(vkCreateDescriptorPool(device, &pi, nullptr, &pool));
    vector<VkDescriptorSetLayout> layouts(4);
    vector<VkDescriptorSet> sets(4);
    for (uint32_t s = 0; s < 4; s++) {
        vector<VkDescriptorSetLayoutBinding> b;
        for (auto &r : resources) if (r.set == s) b.push_back({r.binding, r.type, 1, stages, nullptr});
        VkDescriptorSetLayoutCreateInfo l{VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO};
        l.bindingCount = uint32_t(b.size());
        l.pBindings = b.data();
        VK(vkCreateDescriptorSetLayout(device, &l, nullptr, &layouts[s]));
    }
    VkDescriptorSetAllocateInfo si{VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO};
    si.descriptorPool = pool;
    si.descriptorSetCount = 4;
    si.pSetLayouts = layouts.data();
    VK(vkAllocateDescriptorSets(device, &si, sets.data()));
    for (auto &r : resources) {
        VkDescriptorBufferInfo b{r.buffer.buffer, 0, VK_WHOLE_SIZE};
        VkDescriptorImageInfo m{r.sampler, r.image.view, r.storage ? VK_IMAGE_LAYOUT_GENERAL : VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL};
        VkWriteDescriptorSet d{VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET};
        d.dstSet = sets[r.set];
        d.dstBinding = r.binding;
        d.descriptorCount = 1;
        d.descriptorType = r.type;
        d.pBufferInfo = &b;
        d.pImageInfo = &m;
        vkUpdateDescriptorSets(device, 1, &d, 0, nullptr);
    }
    VkPushConstantRange range{stages, 0, uint32_t(push.size())};
    VkPipelineLayoutCreateInfo li{VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO};
    li.setLayoutCount = 4;
    li.pSetLayouts = layouts.data();
    li.pushConstantRangeCount = !push.empty();
    li.pPushConstantRanges = &range;
    VkPipelineLayout layout;
    VK(vkCreatePipelineLayout(device, &li, nullptr, &layout));
    const auto point = comp.empty() ? VK_PIPELINE_BIND_POINT_GRAPHICS : VK_PIPELINE_BIND_POINT_COMPUTE;
    if (!push.empty()) vkCmdPushConstants(c, layout, stages, 0, uint32_t(push.size()), push.data());
    vkCmdBindDescriptorSets(c, point, layout, 0, 4, sets.data(), 0, nullptr);

    VkPipeline pipeline;
    Image color{}, depth{};
    if (!comp.empty()) {
        VkComputePipelineCreateInfo p{VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO};
        p.stage = {VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO, nullptr, 0, VK_SHADER_STAGE_COMPUTE_BIT, shader(comp), "main", nullptr};
        p.layout = layout;
        VK(vkCreateComputePipelines(device, VK_NULL_HANDLE, 1, &p, nullptr, &pipeline));
        vkCmdBindPipeline(c, point, pipeline);
        vkCmdDispatch(c, groups[0], groups[1], groups[2]);
    } else {
        const VkPipelineShaderStageCreateInfo two[] = {
            {VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO, nullptr, 0, VK_SHADER_STAGE_VERTEX_BIT, shader(vert), "main", nullptr},
            {VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO, nullptr, 0, VK_SHADER_STAGE_FRAGMENT_BIT, shader(frag), "main", nullptr}};
        VkPipelineVertexInputStateCreateInfo vi{VK_STRUCTURE_TYPE_PIPELINE_VERTEX_INPUT_STATE_CREATE_INFO};
        vi.vertexBindingDescriptionCount = uint32_t(vertex_bindings.size());
        vi.pVertexBindingDescriptions = vertex_bindings.data();
        vi.vertexAttributeDescriptionCount = uint32_t(attributes.size());
        vi.pVertexAttributeDescriptions = attributes.data();
        VkPipelineInputAssemblyStateCreateInfo ia{VK_STRUCTURE_TYPE_PIPELINE_INPUT_ASSEMBLY_STATE_CREATE_INFO};
        ia.topology = topology ? VK_PRIMITIVE_TOPOLOGY_TRIANGLE_STRIP : VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST;
        VkPipelineViewportStateCreateInfo vp{VK_STRUCTURE_TYPE_PIPELINE_VIEWPORT_STATE_CREATE_INFO};
        vp.viewportCount = vp.scissorCount = 1;
        vp.pViewports = &viewport;
        vp.pScissors = &scissor;
        VkPipelineRasterizationStateCreateInfo rs{VK_STRUCTURE_TYPE_PIPELINE_RASTERIZATION_STATE_CREATE_INFO};
        rs.cullMode = cull == 1 ? VK_CULL_MODE_FRONT_BIT : cull == 2 ? VK_CULL_MODE_BACK_BIT : VK_CULL_MODE_NONE;
        rs.frontFace = front ? VK_FRONT_FACE_CLOCKWISE : VK_FRONT_FACE_COUNTER_CLOCKWISE;
        rs.lineWidth = 1;
        VkPipelineMultisampleStateCreateInfo ms{VK_STRUCTURE_TYPE_PIPELINE_MULTISAMPLE_STATE_CREATE_INFO};
        ms.rasterizationSamples = VkSampleCountFlagBits(samples);
        VkPipelineDepthStencilStateCreateInfo ds{VK_STRUCTURE_TYPE_PIPELINE_DEPTH_STENCIL_STATE_CREATE_INFO};
        ds.depthTestEnable = compare >= 0;
        ds.depthWriteEnable = depth_write;
        ds.depthCompareOp = VkCompareOp(compare < 0 ? 7 : compare);
        const bool marked = !stencil_out.empty();
        const VkFormat deep = marked ? VK_FORMAT_D32_SFLOAT_S8_UINT : VK_FORMAT_D32_SFLOAT;
        const VkImageAspectFlags both = VK_IMAGE_ASPECT_DEPTH_BIT | (marked ? VK_IMAGE_ASPECT_STENCIL_BIT : 0);
        ds.stencilTestEnable = marked;
        ds.front = faces[0];
        ds.back = faces[1];
        VkPipelineColorBlendAttachmentState at{};
        at.colorWriteMask = 15;
        at.blendEnable = blend != 0;
        at.srcColorBlendFactor = blend == 1 ? VK_BLEND_FACTOR_SRC_ALPHA : VK_BLEND_FACTOR_ONE;
        at.dstColorBlendFactor = at.dstAlphaBlendFactor = blend == 3 ? VK_BLEND_FACTOR_ONE : VK_BLEND_FACTOR_ONE_MINUS_SRC_ALPHA;
        at.srcAlphaBlendFactor = VK_BLEND_FACTOR_ONE;
        VkPipelineColorBlendStateCreateInfo cb{VK_STRUCTURE_TYPE_PIPELINE_COLOR_BLEND_STATE_CREATE_INFO};
        // (An image that the shader gives nothing for must be left alone: the third of split.frag's.)
        vector<VkPipelineColorBlendAttachmentState> ats(1 + others.size(), at);
        if (others.size() == 3) ats[2].colorWriteMask = 0;
        cb.attachmentCount = uint32_t(ats.size());
        cb.pAttachments = ats.data();
        VkPipelineRenderingCreateInfo ri{VK_STRUCTURE_TYPE_PIPELINE_RENDERING_CREATE_INFO};
        vector<VkFormat> formats{format};
        for (auto &o : others) formats.push_back(o.format);
        ri.colorAttachmentCount = uint32_t(formats.size());
        ri.pColorAttachmentFormats = formats.data();
        ri.depthAttachmentFormat = deep;
        if (marked) ri.stencilAttachmentFormat = deep;
        VkGraphicsPipelineCreateInfo p{VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO, &ri};
        p.stageCount = 2;
        p.pStages = two;
        p.pVertexInputState = &vi;
        p.pInputAssemblyState = &ia;
        p.pViewportState = &vp;
        p.pRasterizationState = &rs;
        p.pMultisampleState = &ms;
        p.pDepthStencilState = &ds;
        p.pColorBlendState = &cb;
        p.layout = layout;
        VK(vkCreateGraphicsPipelines(device, VK_NULL_HANDLE, 1, &p, nullptr, &pipeline));
        color = make_image(w, h, format, VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT);
        auto drawn_on = [&](VkFormat f, uint32_t n) {
            Image i = make_image(w, h, f, VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT, n);
            to_layout(c, i, VK_IMAGE_ASPECT_COLOR_BIT, VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL);
            return i;
        };
        for (auto &o : others) { o.image = drawn_on(o.format, 1); if (samples > 1) o.many = drawn_on(o.format, samples); }
        depth = make_image(w, h, deep, VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT, samples);
        Image many{};
        if (samples > 1) many = drawn_on(format, samples);
        to_layout(c, color, VK_IMAGE_ASPECT_COLOR_BIT, VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL);
        to_layout(c, depth, both, VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_DEPTH_STENCIL_ATTACHMENT_OPTIMAL);
        VkRenderingAttachmentInfo ca{VK_STRUCTURE_TYPE_RENDERING_ATTACHMENT_INFO}, da{VK_STRUCTURE_TYPE_RENDERING_ATTACHMENT_INFO};
        ca.imageView = color.view;
        ca.imageLayout = VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL;
        ca.loadOp = VK_ATTACHMENT_LOAD_OP_CLEAR;
        ca.storeOp = VK_ATTACHMENT_STORE_OP_STORE;
        memcpy(ca.clearValue.color.float32, clear, 16);
        da = ca;
        if (samples > 1) {
            ca.imageView = many.view;
            ca.storeOp = VK_ATTACHMENT_STORE_OP_DONT_CARE;
            ca.resolveMode = VK_RESOLVE_MODE_AVERAGE_BIT;
            ca.resolveImageView = color.view;
            ca.resolveImageLayout = VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL;
        }
        da.imageView = depth.view;
        da.imageLayout = VK_IMAGE_LAYOUT_DEPTH_STENCIL_ATTACHMENT_OPTIMAL;
        da.clearValue.depthStencil = {clear[4], marks};
        VkRenderingInfo rn{VK_STRUCTURE_TYPE_RENDERING_INFO};
        rn.renderArea.extent = {w, h};
        rn.layerCount = 1;
        vector<VkRenderingAttachmentInfo> cas{ca};
        for (auto &o : others) {
            ca.imageView = samples > 1 ? o.many.view : o.image.view;
            if (samples > 1) ca.resolveImageView = o.image.view;
            ca.clearValue.color = o.clear;
            cas.push_back(ca);
        }
        rn.colorAttachmentCount = uint32_t(cas.size());
        rn.pColorAttachments = cas.data();
        rn.pDepthAttachment = &da;
        if (marked) rn.pStencilAttachment = &da;
        vkCmdBeginRendering(c, &rn);
        vkCmdBindPipeline(c, point, pipeline);
        for (uint32_t k = 0; k < vertices.size(); k++) { VkDeviceSize zero = 0; vkCmdBindVertexBuffers(c, k, 1, &vertices[k].buffer, &zero); }
        if (indices.buffer) { vkCmdBindIndexBuffer(c, indices.buffer, 0, index_type); vkCmdDrawIndexed(c, count, copies, first, base, first_copy); }
        else vkCmdDraw(c, count, copies, first, first_copy);
        vkCmdEndRendering(c);
        to_layout(c, color, VK_IMAGE_ASPECT_COLOR_BIT, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL);
        to_layout(c, depth, both, VK_IMAGE_LAYOUT_DEPTH_STENCIL_ATTACHMENT_OPTIMAL, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL);
        auto out = [&](const Image &from, VkImageAspectFlags aspect, uint32_t bytes, const string &name) {
            Buffer b = make_buffer(size_t(w) * h * bytes, VK_BUFFER_USAGE_TRANSFER_DST_BIT);
            auto copy = whole(from, aspect);
            vkCmdCopyImageToBuffer(c, from.image, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, b.buffer, 1, &copy);
            outs.push_back({b, name});
        };
        out(color, VK_IMAGE_ASPECT_COLOR_BIT, pixel(format), color_out);
        for (auto &o : others) {
            to_layout(c, o.image, VK_IMAGE_ASPECT_COLOR_BIT, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL);
            out(o.image, VK_IMAGE_ASPECT_COLOR_BIT, pixel(o.format), o.out);
        }
        // (What is only there while it is drawn nobody reads.)
        if (samples == 1) out(depth, VK_IMAGE_ASPECT_DEPTH_BIT, 4, depth_out);
        if (marked && samples == 1) out(depth, VK_IMAGE_ASPECT_STENCIL_BIT, 1, stencil_out);
    }
    for (auto &r : resources) if (r.storage) {
        Buffer b = make_buffer(size_t(r.image.w) * r.image.h * r.pixel, VK_BUFFER_USAGE_TRANSFER_DST_BIT);
        to_layout(c, r.image, VK_IMAGE_ASPECT_COLOR_BIT, VK_IMAGE_LAYOUT_GENERAL, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL);
        auto copy = whole(r.image, VK_IMAGE_ASPECT_COLOR_BIT);
        vkCmdCopyImageToBuffer(c, r.image.image, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, b.buffer, 1, &copy);
        outs.push_back({b, r.out});
    }
    VkMemoryBarrier seen{VK_STRUCTURE_TYPE_MEMORY_BARRIER, nullptr, VK_ACCESS_MEMORY_WRITE_BIT, VK_ACCESS_HOST_READ_BIT};
    vkCmdPipelineBarrier(c, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, VK_PIPELINE_STAGE_HOST_BIT, 0, 1, &seen, 0, nullptr, 0, nullptr);
    VK(vkEndCommandBuffer(c));
    VkSubmitInfo sub{VK_STRUCTURE_TYPE_SUBMIT_INFO};
    sub.commandBufferCount = 1;
    sub.pCommandBuffers = &c;
    VkFenceCreateInfo fi{VK_STRUCTURE_TYPE_FENCE_CREATE_INFO};
    VkFence fence;
    VK(vkCreateFence(device, &fi, nullptr, &fence));
    VK(vkQueueSubmit(queue, 1, &sub, fence));
    VK(vkWaitForFences(device, 1, &fence, VK_TRUE, 20'000'000'000));
    for (auto &o : outs) {
        ofstream f(dir + "/" + o.name, ios::binary);
        f.write(static_cast<char *>(o.buffer.at), o.buffer.bytes);
        require(bool(f), "Cannot write " + o.name);
    }
    VK(vkDeviceWaitIdle(device));
    // One job a process: what was made ends with it.
    cout << argv[2] << ": done\n" << flush;
    _Exit(0);
} catch (const exception &e) {
    cerr << e.what() << "\n";
    return 1;
}
