#pragma once

// Duplicate-detection hashing (protocol v5). Hashes files where they are, so
// no file content crosses the cable.
//
// HASH <edges|full> <size> <mtime> <hex path> [<size> <mtime> <hex path> ...]
//   → {"status":"ok","uid":U,"read_only":R,"count":N}\n
//   → for each file, any number of {"progress":B}\n lines (bytes hashed so
//     far in that file), then exactly one of
//       {"hash":"<64 hex>","complete":C,"dev":D,"ino":I}\n
//       {"error":"changed"|"unavailable"}\n
//   → {"status":"done"}\n, then EOF.
//
// Paths are hex-encoded so any filename bytes fit on one command line. Each
// file is opened exactly as READ opens it (file_read::open_scanned): one
// component at a time beneath the pinned scan root, never following links.
// A file whose size or modification time differs from the scan's, before or
// after hashing, is reported as "changed" and never hashed into a result.
//
// "edges" hashes the first and last 64 KiB (the whole file when it is at most
// 128 KiB, reported as complete). "full" hashes every byte. Closing the
// connection cancels: the daemon checks for it while hashing a large file.

#include <cerrno>
#include <cstdint>
#include <cstdlib>
#include <string>
#include <vector>
#include <fcntl.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <unistd.h>

#include "file_read.h"
#include "sha256.h"

namespace file_hash {

constexpr std::uint64_t EDGE_BYTES = 64 * 1024;
constexpr size_t MAX_FILES = 256;
constexpr std::uint64_t PROGRESS_EVERY = 32ull * 1024 * 1024;

struct Request {
    std::uint64_t size = 0;
    std::int64_t mtime = 0;
    std::string path;
};

inline int hex_value(char c) {
    if (c >= '0' && c <= '9') return c - '0';
    if (c >= 'a' && c <= 'f') return c - 'a' + 10;
    return -1;
}

inline bool next_token(const std::string& line, size_t& at, std::string& token) {
    if (at >= line.size()) return false;
    const size_t end = line.find(' ', at);
    const size_t stop = end == std::string::npos ? line.size() : end;
    token = line.substr(at, stop - at);
    at = stop == line.size() ? stop : stop + 1;
    return !token.empty();
}

inline bool parse_unsigned(const std::string& text, std::uint64_t& value) {
    if (text.empty() || text.size() > 19) return false;
    value = 0;
    for (char c : text) {
        if (c < '0' || c > '9') return false;
        value = value * 10 + static_cast<std::uint64_t>(c - '0');
    }
    return true;
}

inline bool parse_signed(const std::string& text, std::int64_t& value) {
    const bool negative = !text.empty() && text[0] == '-';
    std::uint64_t magnitude = 0;
    if (!parse_unsigned(negative ? text.substr(1) : text, magnitude)) return false;
    value = negative ? -static_cast<std::int64_t>(magnitude) : static_cast<std::int64_t>(magnitude);
    return true;
}

inline bool decode_path(const std::string& hex, std::string& path) {
    if (hex.empty() || hex.size() % 2 != 0) return false;
    path.clear();
    for (size_t i = 0; i < hex.size(); i += 2) {
        const int high = hex_value(hex[i]), low = hex_value(hex[i + 1]);
        if (high < 0 || low < 0) return false;
        const char c = static_cast<char>(high << 4 | low);
        if (c == '\0') return false;
        path.push_back(c);
    }
    return true;
}

// Parses everything after "HASH ". Any malformed field rejects the request.
inline bool parse(const std::string& arguments, bool& full, std::vector<Request>& requests) {
    // Fields are separated by exactly one space; no leading or trailing one.
    if (arguments.empty() || arguments.back() == ' ') return false;
    size_t at = 0;
    std::string mode;
    if (!next_token(arguments, at, mode) || (mode != "edges" && mode != "full")) return false;
    full = mode == "full";
    std::string size, mtime, hex;
    while (at < arguments.size()) {
        Request request;
        if (!next_token(arguments, at, size) || !next_token(arguments, at, mtime) ||
            !next_token(arguments, at, hex) || !parse_unsigned(size, request.size) ||
            !parse_signed(mtime, request.mtime) || !decode_path(hex, request.path) ||
            requests.size() >= MAX_FILES) {
            return false;
        }
        requests.push_back(std::move(request));
    }
    return !requests.empty();
}

inline bool matches(const struct stat& info, const Request& request) {
    return S_ISREG(info.st_mode) && static_cast<std::uint64_t>(info.st_size) == request.size &&
           static_cast<std::int64_t>(info.st_mtime) == request.mtime;
}

// True when the host closed the connection (or sent anything at all, which
// the protocol never does): either way, stop hashing.
inline bool host_gone(int fd) {
    char byte;
    const ssize_t n = ::recv(fd, &byte, 1, MSG_PEEK | MSG_DONTWAIT);
    return n == 0 || n > 0 || (n < 0 && errno != EAGAIN && errno != EWOULDBLOCK && errno != EINTR);
}

enum class Outcome { Hashed, Changed, Unavailable, Stopped };

// Reads `length` bytes from `offset` into the hasher. A short read means the
// file shrank since it was checked, which counts as changed.
inline Outcome hash_range(int fd, int file, std::uint64_t offset, std::uint64_t length,
                          sha256::Hasher& hasher, std::vector<char>& buffer,
                          std::uint64_t& done, std::uint64_t& reported) {
    while (length > 0) {
        size_t chunk = buffer.size();
        if (static_cast<std::uint64_t>(chunk) > length) chunk = static_cast<size_t>(length);
        const ssize_t n = ::pread(file, buffer.data(), chunk, static_cast<off_t>(offset));
        if (n < 0 && errno == EINTR) continue;
        if (n < 0) return Outcome::Unavailable;
        if (n == 0) return Outcome::Changed;
        hasher.update(buffer.data(), static_cast<size_t>(n));
        offset += static_cast<std::uint64_t>(n);
        length -= static_cast<std::uint64_t>(n);
        done += static_cast<std::uint64_t>(n);
        if (done - reported >= PROGRESS_EVERY) {
            if (host_gone(fd)) return Outcome::Stopped;
            const std::string line = "{\"progress\":" + std::to_string(done) + "}\n";
            if (!file_read::send_all(fd, line.data(), line.size())) return Outcome::Stopped;
            reported = done;
        }
    }
    return Outcome::Hashed;
}

inline Outcome hash_one(int fd, const Request& request, bool full, std::vector<char>& buffer,
                        std::string& reply) {
    safe_delete::Fd opened(-1);
    struct stat before{};
    const auto error = file_read::open_scanned(request.path, opened, before);
    if (error == file_read::OpenError::NotRegular) return Outcome::Changed;
    if (error != file_read::OpenError::None) return Outcome::Unavailable;
    if (!matches(before, request)) return Outcome::Changed;
#ifdef POSIX_FADV_SEQUENTIAL
    if (full) ::posix_fadvise(opened.get(), 0, 0, POSIX_FADV_SEQUENTIAL);
#endif

    sha256::Hasher hasher(sha256::best_blocks());
    std::uint64_t done = 0, reported = 0;
    const bool complete = full || request.size <= 2 * EDGE_BYTES;
    Outcome outcome;
    if (complete) {
        outcome = hash_range(fd, opened.get(), 0, request.size, hasher, buffer, done, reported);
    } else {
        outcome = hash_range(fd, opened.get(), 0, EDGE_BYTES, hasher, buffer, done, reported);
        if (outcome == Outcome::Hashed) {
            outcome = hash_range(fd, opened.get(), request.size - EDGE_BYTES, EDGE_BYTES,
                                 hasher, buffer, done, reported);
        }
    }
    if (outcome != Outcome::Hashed) return outcome;
    // A write while hashing changes the size or modification time.
    struct stat after{};
    if (::fstat(opened.get(), &after) != 0 || !matches(after, request) ||
        !safe_delete::same_entry(before, after)) {
        return Outcome::Changed;
    }

    static const char digits[] = "0123456789abcdef";
    const auto digest = hasher.finish();
    reply = "{\"hash\":\"";
    for (std::uint8_t byte : digest) {
        reply.push_back(digits[byte >> 4]);
        reply.push_back(digits[byte & 15]);
    }
    reply += "\",\"complete\":";
    reply += complete ? "true" : "false";
    reply += ",\"dev\":" + std::to_string(static_cast<unsigned long long>(before.st_dev));
    reply += ",\"ino\":" + std::to_string(static_cast<unsigned long long>(before.st_ino));
    reply += "}\n";
    return Outcome::Hashed;
}

inline void handle(int fd, const std::string& arguments) {
    if (g_scan_root.fd.get() < 0) {
        file_read::send_error(fd, "no_scan_root", "No completed scan to check for duplicates");
        return;
    }
    if (!g_scan_root.unchanged()) {
        file_read::send_error(fd, "scan_root_changed", "Scan root changed; rescan first");
        return;
    }
    bool full = false;
    std::vector<Request> requests;
    if (!parse(arguments, full, requests)) {
        file_read::send_error(fd, "invalid_request", "Invalid duplicate check request");
        return;
    }
    std::string header = "{\"status\":\"ok\",\"uid\":" + std::to_string(::geteuid()) +
                         ",\"read_only\":" + (g_read_only ? "true" : "false") +
                         ",\"count\":" + std::to_string(requests.size()) + "}\n";
    if (!file_read::send_all(fd, header.data(), header.size())) return;

    std::vector<char> buffer(1024 * 1024);
    for (const Request& request : requests) {
        std::string reply;
        switch (hash_one(fd, request, full, buffer, reply)) {
        case Outcome::Hashed: break;
        case Outcome::Changed: reply = "{\"error\":\"changed\"}\n"; break;
        case Outcome::Unavailable: reply = "{\"error\":\"unavailable\"}\n"; break;
        case Outcome::Stopped: return;
        }
        if (!file_read::send_all(fd, reply.data(), reply.size())) return;
    }
    const char done[] = "{\"status\":\"done\"}\n";
    file_read::send_all(fd, done, sizeof(done) - 1);
}

} // namespace file_hash
