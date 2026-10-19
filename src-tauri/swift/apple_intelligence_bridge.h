#ifndef apple_intelligence_bridge_h
#define apple_intelligence_bridge_h

#include <stdint.h>

// C-compatible function declarations for Swift bridge

#ifdef __cplusplus
extern "C" {
#endif

typedef void (*MeetingAudioCallback)(uint64_t context, int32_t track, const float *samples, int32_t count, int64_t timestamp_us, int32_t source_rate, int32_t source_channels);

typedef struct {
    char* response;
    int success; // 0 for failure, 1 for success
    char* error_message; // Only valid when success = 0
} AppleLLMResponse;

typedef struct {
    char* bundle_id;
    char* localized_name;
    int success; // 0 for failure, 1 for success
    char* error_message; // Only valid when success = 0
} FrontmostAppResponse;

typedef struct {
    char* json_payload;
    int success; // 0 for failure, 1 for success
    char* error_message; // Only valid when success = 0
} ScreenContextCaptureResponse;

typedef struct {
    unsigned char* bgra; // packed BGRA bytes; length = stride * height
    unsigned int width;
    unsigned int height;
    unsigned int stride; // bytes per row
    unsigned int display_id;
    long long captured_at_ms;
    int success; // 0 for failure, 1 for success
    char* error_message; // Only valid when success = 0
} ScreenContextBitmapResponse;

typedef struct {
    char* json_payload;
    int success; // 0 for failure, 1 for success
    char* error_message; // Only valid when success = 0
} AppleSpeechTranscriptionResponse;

typedef struct {
    char* value;
    int success; // 0 for failure, 1 for success
    char* error_message; // Only valid when success = 0
} AuthorizedFileResponse;

// Check if Apple Intelligence is available on the device
int is_apple_intelligence_available(void);

// Process text using Apple's on-device LLM with separate system prompt and user content
AppleLLMResponse* process_text_with_system_prompt_apple(const char* system_prompt, const char* user_content, int max_tokens);

// Answer a question without the transcript-cleanup generation schema.
AppleLLMResponse* answer_with_system_prompt_apple(const char* system_prompt, const char* user_content, int max_tokens);

// Free memory allocated by the Apple LLM response
void free_apple_llm_response(AppleLLMResponse* response);

// Look up the frontmost macOS application for app-aware tone selection.
FrontmostAppResponse* get_frontmost_app_context_apple(void);

// Free memory allocated by the frontmost app lookup response.
void free_frontmost_app_response(FrontmostAppResponse* response);

// Check whether Screen Recording permission is currently granted.
int check_screen_recording_permission_apple(void);

// Capture OCR snippets for the active display and return a JSON payload.
ScreenContextCaptureResponse* capture_screen_context_apple(const char* quality_mode, int max_words, int timeout_ms);

// Free memory allocated by the screen context capture response.
void free_screen_context_capture_response(ScreenContextCaptureResponse* response);

// Capture only the active display as packed BGRA bytes.
ScreenContextBitmapResponse* capture_screen_context_bitmap_apple(int timeout_ms);

// Free memory allocated by capture_screen_context_bitmap_apple.
void free_screen_context_bitmap_response(ScreenContextBitmapResponse* response);

// Check whether Apple SpeechAnalyzer transcription is available.
int is_apple_speech_analyzer_available(void);

// Transcribe mono f32 PCM audio with Apple's SpeechAnalyzer.
AppleSpeechTranscriptionResponse* transcribe_with_apple_speech(
    const float* samples,
    int sample_count,
    int sample_rate,
    const char* locale_identifier,
    int progressive
);

// Free memory allocated by an Apple Speech transcription response.
void free_apple_speech_transcription_response(AppleSpeechTranscriptionResponse* response);

// Return active browser URL for whitelisted browser bundle IDs, or NULL.
char* active_browser_url_for_bundle_id(const char* bundle_id);

// Persist and use user-selected folder access in sandboxed App Store builds.
AuthorizedFileResponse* create_security_scoped_bookmark_apple(const char* directory_path);
AuthorizedFileResponse* write_security_scoped_file_apple(
    const char* bookmark_base64,
    const char* filename,
    const char* content
);
AuthorizedFileResponse* test_security_scoped_file_write_apple(
    const char* bookmark_base64,
    const char* filename,
    const char* content
);
AuthorizedFileResponse* reveal_security_scoped_file_apple(
    const char* bookmark_base64,
    const char* filename
);
void free_authorized_file_response(AuthorizedFileResponse* response);

#ifdef __cplusplus
}
#endif

#endif /* apple_intelligence_bridge_h */
