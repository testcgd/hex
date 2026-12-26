#ifndef QWEN_LIVE_H
#define QWEN_LIVE_H

#include <stddef.h>
#include <stdint.h>

#if defined(_WIN32)
#  if defined(QWEN_LIVE_BUILD)
#    define QWEN_LIVE_API __declspec(dllexport)
#  else
#    define QWEN_LIVE_API __declspec(dllimport)
#  endif
#else
#  define QWEN_LIVE_API
#endif

#ifdef __cplusplus
extern "C" {
#endif

typedef struct qwen_live qwen_live;

enum {
    QWEN_LIVE_AUTO = 0,
    QWEN_LIVE_CPU = 1,
    QWEN_LIVE_VULKAN = 2
};

/* Positive statuses originate in the linked transcribe library. */
enum {
    QWEN_LIVE_OK = 0,
    QWEN_LIVE_INVALID_ARGUMENT = -1,
    QWEN_LIVE_WRONG_STATE = -2,
    QWEN_LIVE_BUFFER_TOO_SMALL = -3,
    QWEN_LIVE_UNSUPPORTED_MODEL = -4,
    QWEN_LIVE_CANCELLED = -5,
    QWEN_LIVE_NO_MEMORY = -6,
    QWEN_LIVE_INTERNAL_ERROR = -7
};

QWEN_LIVE_API uint32_t qwen_live_abi_version(void);
/* Process-lifetime, read-only UTF-8; never free it. */
QWEN_LIVE_API const char *qwen_live_status_string(int32_t status);

/* All strings are NUL-terminated UTF-8. On failure *out is NULL. */
QWEN_LIVE_API int32_t qwen_live_create(const char *model_path, int32_t backend, qwen_live **out);
/* Owner must join all feed/finalize/cancel callers before destroy. NULL is harmless. */
QWEN_LIVE_API void qwen_live_destroy(qwen_live *handle);

/* Idle only. language is "zh", "auto" or NULL. Vocabulary is borrowed only during this call. */
QWEN_LIVE_API int32_t qwen_live_begin(qwen_live *handle, const char *language,
                                      const char *const *vocabulary, size_t count);
/* 16 kHz mono float32. Length is a sample count; an empty feed is a no-op. */
QWEN_LIVE_API int32_t qwen_live_feed(qwen_live *handle, const float *pcm, size_t samples);
/* Active or finalized. required includes NUL. Pass NULL/0 to query. revision is optional.
   Always copy the whole snapshot anew; tentative text can shrink or replace earlier words. */
QWEN_LIVE_API int32_t qwen_live_copy_text(qwen_live *handle, char *dst, size_t capacity,
                                          size_t *required, int32_t *revision);
/* Runs the original full-audio final decode. Call copy_text after success. */
QWEN_LIVE_API int32_t qwen_live_finalize(qwen_live *handle);
/* The only call allowed concurrently on a handle. Cancellation is cooperative. */
QWEN_LIVE_API void qwen_live_request_cancel(qwen_live *handle);
/* Owner-thread only; discards audio/text and clears cancellation. Keeps model loaded. */
QWEN_LIVE_API int32_t qwen_live_reset(qwen_live *handle);

#ifdef __cplusplus
}
#endif
#endif
