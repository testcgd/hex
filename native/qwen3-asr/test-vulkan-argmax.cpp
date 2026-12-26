// Compare the default and opt-in Qwen argmax kernels on the same Vulkan device.
// Run with GGML_VK_QWEN_WIDE_ARGMAX=1 on the target RTX 4060 Ti.
#include "ggml-alloc.h"
#include "ggml-backend.h"
#include "ggml-vulkan.h"
#include "ggml.h"

#include <algorithm>
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <limits>
#include <random>
#include <vector>

int main() {
    const char * enabled = std::getenv("GGML_VK_QWEN_WIDE_ARGMAX");
    if (!enabled || std::strcmp(enabled, "1")) {
        std::fprintf(stderr, "Set GGML_VK_QWEN_WIDE_ARGMAX=1 for this test.\n");
        return 2;
    }
    constexpr int width   = 151936;
    auto *        backend = ggml_backend_vk_init(0);
    if (!backend) {
        return 2;
    }
    auto * ctx = ggml_init({ 2 * 1024 * 1024, nullptr, true });
    if (!ctx) {
        ggml_backend_free(backend);
        return 2;
    }
    auto * input = ggml_new_tensor_1d(ctx, GGML_TYPE_F32, width);
    ggml_set_input(input);
    auto * stock = ggml_argmax(ctx, input);
    auto * wide  = ggml_argmax(ctx, input);
    ggml_set_name(stock, "step.argmax");
    ggml_set_name(wide, "qwen3_asr.0_6b.step.argmax");
    ggml_set_output(stock);
    ggml_set_output(wide);
    auto * graph = ggml_new_graph_custom(ctx, 32, false);
    ggml_build_forward_expand(graph, stock);
    ggml_build_forward_expand(graph, wide);
    auto * buffer = ggml_backend_alloc_ctx_tensors(ctx, backend);
    if (!buffer) {
        ggml_free(ctx);
        ggml_backend_free(backend);
        return 2;
    }
    int                checked = 0;
    std::vector<float> logits(width, 0.0f);
    auto               match = [&](int expected = -1) {
        ggml_backend_tensor_set(input, logits.data(), 0, width * sizeof(float));
        if (ggml_backend_graph_compute(backend, graph) != GGML_STATUS_SUCCESS) {
            return false;
        }
        int a = -1, b = -1;
        ggml_backend_tensor_get(stock, &a, 0, sizeof(a));
        ggml_backend_tensor_get(wide, &b, 0, sizeof(b));
        if (a != b || a < 0 || a >= width || (expected >= 0 && a != expected)) {
            std::fprintf(stderr, "Mismatch on row %d: stock=%d candidate=%d expected=%d\n", checked, a, b, expected);
            return false;
        }
        ++checked;
        return true;
    };
    bool ok   = match(0);
    // The original 32-lane reduction takes lane 16 over lane 1 at equal logits.
    logits[1] = logits[16] = 1.0f;
    ok                     = ok && match(16);
    logits[width - 1]      = std::nextafter(1.0f, 2.0f);
    ok                     = ok && match(width - 1);
    std::mt19937 rng(19);
    for (int row = 0; ok && row < 128; ++row) {
        for (float & v : logits) {
            v = static_cast<float>(rng() % (row % 2 ? 65536 : 32));
        }
        if (row % 4 == 0) {
            logits[row / 4] = std::numeric_limits<float>::quiet_NaN();
        } else if (row % 4 == 1) {
            logits[rng() % width] = logits[rng() % width] = std::numeric_limits<float>::infinity();
        } else if (row % 4 == 2) {
            logits[511] = logits[1023] = logits[width - 1] = 100000.0f;
        } else {
            logits[rng() % width] = 100000.0f;
        }
        ok = match();
    }
    ggml_backend_buffer_free(buffer);
    ggml_free(ctx);
    ggml_backend_free(backend);
    std::printf("%d Vulkan rows compared\n", checked);
    return ok ? 0 : 1;
}
