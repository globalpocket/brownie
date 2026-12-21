// BROWNIE Voice offline transcription worker. A single parent owns both pipes.
#include <whisper.h>

#include <CoreFoundation/CFString.h>
#include <algorithm>
#include <array>
#include <bit>
#include <cerrno>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <fcntl.h>
#include <memory>
#include <string>
#include <sys/stat.h>
#include <unistd.h>
#include <vector>

namespace {
static_assert(std::endian::native == std::endian::little);
static_assert(WHISPER_SAMPLE_RATE == 16000);
constexpr uint32_t max_prompt = 2048;
constexpr uint32_t max_text = 4096;
enum class Status : uint8_t { ok = 0, no_speech = 1, error = 2 };

// Keep stdout exclusively for binary replies. Model initialization and teardown
// can print file paths or other native diagnostics on either standard stream.
int reserve_pipe() {
    struct stat info {};
    for (int fd : {STDIN_FILENO, STDOUT_FILENO}) {
        if (fstat(fd, &info) != 0 || !S_ISFIFO(info.st_mode)) return -1;
    }
    const int output = fcntl(STDOUT_FILENO, F_DUPFD_CLOEXEC, 3);
    if (output < 0) return -1;
    const int sink = open("/dev/null", O_WRONLY | O_CLOEXEC);
    if (sink < 0 || dup2(sink, STDOUT_FILENO) < 0 || dup2(sink, STDERR_FILENO) < 0) {
        return -1;
    }
    if (sink > STDERR_FILENO) close(sink);
    return output;
}

bool send_bytes(int fd, const void *data, size_t remaining) {
    auto *bytes = static_cast<const uint8_t *>(data);
    while (remaining) {
        const ssize_t n = write(fd, bytes, remaining);
        if (n < 0 && errno == EINTR) continue;
        if (n <= 0) return false;
        remaining -= n;
        bytes += n;
    }
    return true;
}

bool valid_utf8(const std::string &text) {
    if (text.empty()) return true;
    if (text.find('\0') != std::string::npos) return false;
    const auto *bytes = reinterpret_cast<const UInt8 *>(text.data());
    CFStringRef decoded = CFStringCreateWithBytes(
        kCFAllocatorDefault, bytes, text.size(), kCFStringEncodingUTF8, false);
    if (!decoded) return false;
    CFRelease(decoded);
    return true;
}

Status decode(whisper_context *ctx, const std::string &prompt,
              const std::vector<int16_t> &pcm, std::string &text) {
    // Silence and constant DC cannot carry speech. Never ask the model to
    // complete a vocabulary prompt from such input.
    if (std::all_of(pcm.begin(), pcm.end(), [&](int16_t s) { return s == pcm[0]; })) {
        return Status::no_speech;
    }
    std::vector<float> audio(pcm.size());
    std::transform(pcm.begin(), pcm.end(), audio.begin(), [](int16_t s) { return s / 32768.f; });

    auto options = whisper_full_default_params(WHISPER_SAMPLING_GREEDY);
    options.language = "ja";
    options.n_threads = 4;
    options.translate = false;
    options.no_context = true;
    options.initial_prompt = prompt.empty() ? nullptr : prompt.c_str();
    options.suppress_blank = true;
    options.suppress_nst = true;
    options.temperature_inc = 0.f;
    options.print_progress = false;
    options.print_timestamps = false;
    options.print_realtime = false;
    options.print_special = false;
    if (whisper_full(ctx, options, audio.data(), static_cast<int>(audio.size()))) {
        return Status::error;
    }

    // Drop the whole utterance on failure. A partial command is unsafe.
    const int count = whisper_full_n_segments(ctx);
    for (int i = 0; i < count; ++i) {
        if (whisper_full_get_segment_no_speech_prob(ctx, i) > options.no_speech_thold) {
            return Status::no_speech;
        }
        const char *part = whisper_full_get_segment_text(ctx, i);
        if (!part || std::strlen(part) > max_text - text.size()) return Status::error;
        text += part;
    }
    if (!valid_utf8(text)) return Status::error;
    return text.find_first_not_of(" \t\r\n") == std::string::npos || text == prompt
        ? Status::no_speech : Status::ok;
}

bool serve(int output, whisper_context *ctx) {
    if (!send_bytes(output, "BW01", 4)) return false;
    uint64_t last_turn = 0;
    for (;;) {
        // Read fields separately to avoid structure padding on the wire.
        uint64_t turn;
        uint32_t prompt_size, samples;
        const size_t bytes = fread(&turn, 1, sizeof turn, stdin);
        if (!bytes && feof(stdin) && !ferror(stdin)) return true;
        if (bytes != sizeof turn || turn <= last_turn ||
            fread(&prompt_size, sizeof prompt_size, 1, stdin) != 1 ||
            fread(&samples, sizeof samples, 1, stdin) != 1 ||
            prompt_size > max_prompt || samples < 1600 || samples > 320000) {
            return false;
        }
        last_turn = turn;
        std::string prompt(prompt_size, '\0');
        std::vector<int16_t> pcm(samples);
        if (fread(prompt.data(), 1, prompt_size, stdin) != prompt_size || !valid_utf8(prompt) ||
            fread(pcm.data(), sizeof(int16_t), samples, stdin) != samples) {
            return false;
        }

        std::string text;
        const auto status = decode(ctx, prompt, pcm, text);
        const uint32_t size = status == Status::ok ? static_cast<uint32_t>(text.size()) : 0;
        std::array<uint8_t, 13> header;
        std::memcpy(header.data(), &turn, sizeof turn);
        header[8] = static_cast<uint8_t>(status);
        std::memcpy(header.data() + 9, &size, sizeof size);
        if (!send_bytes(output, header.data(), header.size()) ||
            !send_bytes(output, text.data(), size)) return false;
    }
}
}  // namespace

int main(int argc, char **argv) try {
    const int output = reserve_pipe();
    struct stat info {};
    if (output < 0 || argc != 2 || argv[1][0] != '/' ||
        stat(argv[1], &info) != 0 || !S_ISREG(info.st_mode)) {
        return EXIT_FAILURE;
    }
    auto params = whisper_context_default_params();
    params.use_gpu = true;
    std::unique_ptr<whisper_context, decltype(&whisper_free)> ctx(
        whisper_init_from_file_with_params(argv[1], params), whisper_free);
    if (!ctx || !whisper_is_multilingual(ctx.get())) return EXIT_FAILURE;
    return serve(output, ctx.get()) ? EXIT_SUCCESS : EXIT_FAILURE;
} catch (...) {
    return EXIT_FAILURE;
}
