#include "qwen_live.h"
#include <transcribe.h>

#include <atomic>
#include <climits>
#include <cstring>
#include <limits>
#include <memory>
#include <new>

enum class Phase { idle, active, finalized, failed };

struct qwen_live {
    transcribe_model *model = nullptr;
    transcribe_session *session = nullptr;
    std::atomic<bool> cancelled{false};
    Phase phase = Phase::idle;

    ~qwen_live() noexcept {
        // A provider exception must never cross a C caller, including on cleanup.
        if (session) {
            try { transcribe_session_free(session); } catch (...) {}
        }
        if (model) {
            try { transcribe_model_free(model); } catch (...) {}
        }
    }
};

namespace {
bool should_abort(void *user) noexcept {
    return static_cast<qwen_live *>(user)->cancelled.load(std::memory_order_relaxed);
}

int32_t result_code(transcribe_status status) noexcept {
    return status == TRANSCRIBE_ERR_ABORTED ? static_cast<int32_t>(QWEN_LIVE_CANCELLED)
                                            : static_cast<int32_t>(status);
}

template<class Action>
int32_t guarded(qwen_live *owner, Action action) noexcept {
    try {
        return action();
    } catch (const std::bad_alloc &) {
        if (owner) owner->phase = Phase::failed;
        return QWEN_LIVE_NO_MEMORY;
    } catch (...) {
        if (owner) owner->phase = Phase::failed;
        return QWEN_LIVE_INTERNAL_ERROR;
    }
}

int32_t transition(qwen_live *h, transcribe_status status, Phase success) noexcept {
    h->phase = status == TRANSCRIBE_OK ? success : Phase::failed;
    return result_code(status);
}

bool equals(const char *value, const char *expected) noexcept {
    return value && std::strcmp(value, expected) == 0;
}
}

uint32_t qwen_live_abi_version(void) { return 1; }

const char *qwen_live_status_string(int32_t status) {
    switch (status) {
    case QWEN_LIVE_OK: return "ok";
    case QWEN_LIVE_INVALID_ARGUMENT: return "invalid argument";
    case QWEN_LIVE_WRONG_STATE: return "operation unavailable in the current stream state";
    case QWEN_LIVE_BUFFER_TOO_SMALL: return "destination buffer too small";
    case QWEN_LIVE_UNSUPPORTED_MODEL: return "requires a streaming-capable Qwen3-ASR 0.6B 16 kHz GGUF";
    case QWEN_LIVE_CANCELLED: return "cancelled";
    case QWEN_LIVE_NO_MEMORY: return "out of memory";
    case QWEN_LIVE_INTERNAL_ERROR: return "unexpected SDK or inference-library error";
    default:
        try { return transcribe_status_string(status); } catch (...) { return "unknown error"; }
    }
}

int32_t qwen_live_create(const char *model_path, int32_t backend, qwen_live **out) {
    if (!out) return QWEN_LIVE_INVALID_ARGUMENT;
    *out = nullptr;
    if (!model_path || !model_path[0]) return QWEN_LIVE_INVALID_ARGUMENT;
    return guarded(nullptr, [&]() -> int32_t {
        transcribe_model_load_params options;
        transcribe_model_load_params_init(&options);
        switch (backend) {
        case QWEN_LIVE_AUTO: options.backend = TRANSCRIBE_BACKEND_AUTO; break;
        case QWEN_LIVE_CPU: options.backend = TRANSCRIBE_BACKEND_CPU; break;
        case QWEN_LIVE_VULKAN: options.backend = TRANSCRIBE_BACKEND_VULKAN; break;
        default: return QWEN_LIVE_INVALID_ARGUMENT;
        }
        auto handle = std::make_unique<qwen_live>();
        auto status = transcribe_model_load_file(model_path, &options, &handle->model);
        if (status != TRANSCRIBE_OK) return result_code(status);
        transcribe_capabilities caps;
        transcribe_capabilities_init(&caps);
        status = transcribe_model_get_capabilities(handle->model, &caps);
        if (status != TRANSCRIBE_OK) return result_code(status);
        if (!equals(transcribe_model_arch_string(handle->model), "qwen3_asr") ||
            !equals(transcribe_model_variant_string(handle->model), "qwen3-asr-0.6b") ||
            caps.native_sample_rate != 16000 || !caps.supports_streaming) {
            return QWEN_LIVE_UNSUPPORTED_MODEL;
        }
        status = transcribe_session_init(handle->model, nullptr, &handle->session);
        if (status != TRANSCRIBE_OK) return result_code(status);
        transcribe_set_abort_callback(handle->session, should_abort, handle.get());
        *out = handle.release();
        return QWEN_LIVE_OK;
    });
}

void qwen_live_destroy(qwen_live *handle) { delete handle; }

int32_t qwen_live_begin(qwen_live *h, const char *language, const char *const *vocabulary, size_t count) {
    if (!h) return QWEN_LIVE_INVALID_ARGUMENT;
    if (h->phase != Phase::idle) return QWEN_LIVE_WRONG_STATE;
    if ((language && !equals(language, "zh") && !equals(language, "auto")) ||
        (count && !vocabulary) || count > INT32_MAX) return QWEN_LIVE_INVALID_ARGUMENT;
    for (size_t i = 0; i < count; ++i) {
        if (!vocabulary[i] || !vocabulary[i][0]) return QWEN_LIVE_INVALID_ARGUMENT;
    }
    if (should_abort(h)) return QWEN_LIVE_CANCELLED;
    return guarded(h, [&] {
        transcribe_run_params run;
        transcribe_run_params_init(&run);
        run.language = equals(language, "zh") ? "zh" : nullptr;
        run.timestamps = TRANSCRIBE_TIMESTAMPS_NONE;
        run.vocabulary = count ? vocabulary : nullptr;
        run.n_vocabulary = static_cast<int32_t>(count);
        transcribe_stream_params stream;
        transcribe_stream_params_init(&stream);
        stream.commit_policy = TRANSCRIBE_STREAM_COMMIT_ON_FINALIZE;
        return transition(h, transcribe_stream_begin(h->session, &run, &stream), Phase::active);
    });
}

int32_t qwen_live_feed(qwen_live *h, const float *pcm, size_t samples) {
    if (!h) return QWEN_LIVE_INVALID_ARGUMENT;
    if (h->phase != Phase::active) return QWEN_LIVE_WRONG_STATE;
    if (samples && !pcm) return QWEN_LIVE_INVALID_ARGUMENT;
    // Far beyond the model's 120 s stream limit; avoid size_t -> int overflow.
    if (samples > INT_MAX) return TRANSCRIBE_ERR_INPUT_TOO_LONG;
    if (should_abort(h)) return transition(h, TRANSCRIBE_ERR_ABORTED, Phase::active);
    if (!samples) return QWEN_LIVE_OK;
    return guarded(h, [&] {
        const auto status = transcribe_stream_feed(h->session, pcm, static_cast<int>(samples), nullptr);
        // The public provider contract keeps a stream unchanged when a feed contains NaN/Inf.
        if (status == TRANSCRIBE_ERR_INVALID_ARG) return result_code(status);
        return transition(h, status, Phase::active);
    });
}

int32_t qwen_live_copy_text(qwen_live *h, char *dst, size_t capacity, size_t *required, int32_t *revision) {
    if (!required) return QWEN_LIVE_INVALID_ARGUMENT;
    *required = 0;
    if (revision) *revision = 0;
    if (!h || (!dst && capacity)) return QWEN_LIVE_INVALID_ARGUMENT;
    if (h->phase != Phase::active && h->phase != Phase::finalized) return QWEN_LIVE_WRONG_STATE;
    return guarded(h, [&]() -> int32_t {
        transcribe_stream_text text;
        transcribe_stream_text_init(&text);
        const auto status = transcribe_stream_get_text(h->session, &text);
        if (status != TRANSCRIBE_OK) return result_code(status);
        if (text.full_text_bytes >= std::numeric_limits<size_t>::max() ||
            (text.full_text_bytes && !text.full_text)) return QWEN_LIVE_INTERNAL_ERROR;
        const size_t bytes = static_cast<size_t>(text.full_text_bytes);
        *required = bytes + 1;
        if (revision) *revision = transcribe_stream_revision(h->session);
        if (!dst) return QWEN_LIVE_OK;
        if (capacity <= bytes) return QWEN_LIVE_BUFFER_TOO_SMALL;
        if (bytes) std::memcpy(dst, text.full_text, bytes);
        dst[bytes] = '\0';
        return QWEN_LIVE_OK;
    });
}

int32_t qwen_live_finalize(qwen_live *h) {
    if (!h) return QWEN_LIVE_INVALID_ARGUMENT;
    if (h->phase != Phase::active) return QWEN_LIVE_WRONG_STATE;
    if (should_abort(h)) return transition(h, TRANSCRIBE_ERR_ABORTED, Phase::active);
    return guarded(h, [&] {
        return transition(h, transcribe_stream_finalize(h->session, nullptr), Phase::finalized);
    });
}

void qwen_live_request_cancel(qwen_live *h) {
    if (h) h->cancelled.store(true, std::memory_order_relaxed);
}

int32_t qwen_live_reset(qwen_live *h) {
    if (!h) return QWEN_LIVE_INVALID_ARGUMENT;
    return guarded(h, [&]() -> int32_t {
        transcribe_stream_reset(h->session);
        h->cancelled.store(false, std::memory_order_relaxed);
        h->phase = Phase::idle;
        return QWEN_LIVE_OK;
    });
}
