#pragma once

// Authenticated single-file upload (protocol v6 and later).
//
// PUT <size> <mtime> <absolute-path-under-scan-root>
//   <mtime> is the computer file's modification time in seconds since the
//   epoch, kept on the phone copy, or "-" to leave the phone's own time.
//   → {"status":"ready"}\n            the name is free and space is reserved
//   ← exactly <size> payload bytes
//   → {"status":"ok","size":N}\n      published under the requested name
// Any refusal is {"status":"error","code":C,"message":M}\n instead.
//
// The parent folder is reached like READ reaches a file: one component at a
// time from the pinned scan-root descriptor with O_NOFOLLOW, never crossing a
// filesystem. Bytes land in an exclusively created hidden staging file beside
// the target, and only a complete, synced file is published, with a rename
// that refuses an existing name. Every failure, including the host closing
// the connection (Cancel), removes the staging file. An existing file is
// never opened for writing, replaced or truncated.
//
// MKDIR <absolute-path-under-scan-root>
//   → {"status":"ok"}\n               a new, empty folder was created
// Its parent is reached the same way, and the name must be free: an existing
// folder is refused with "exists", never reused, so a folder upload only ever
// writes into folders it created itself. Advertised by PING as
// "upload_folders":true.

#include <cerrno>
#include <cstdint>
#include <cstdio>
#include <string>
#include <vector>
#include <fcntl.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/statvfs.h>
#include <unistd.h>
#if defined(__linux__)
#include <sys/syscall.h>
#endif

#include "file_read.h"
#include "safe_delete.h"

namespace file_write {

// One file may be at most this large.
constexpr std::uint64_t MAX_UPLOAD_BYTES = 64ULL << 30;
// An upload must leave at least this much space free on the phone.
constexpr std::uint64_t FREE_SPACE_RESERVE = 512ULL << 20;
// Staging names start with this; such names are never upload targets.
constexpr const char* STAGING_PREFIX = ".socketsweep-upload-";
constexpr size_t MAX_NAME_BYTES = 255;

inline bool parse_size(const std::string& text, std::uint64_t& size) {
    if (text.empty() || text.size() > 20) return false;
    std::uint64_t value = 0;
    for (const char c : text) {
        if (c < '0' || c > '9') return false;
        const std::uint64_t digit = static_cast<std::uint64_t>(c - '0');
        if (value > (UINT64_MAX - digit) / 10) return false;
        value = value * 10 + digit;
    }
    size = value;
    return true;
}

// Publishes `from` as `to` in `parent`, failing with EEXIST when `to` exists.
// Android's shared-storage layer supports this flag; a kernel or filesystem
// that does not fails safely instead of falling back to a replacing rename.
inline int rename_no_replace(int parent, const char* from, const char* to) {
#if defined(__APPLE__)
    return ::renameatx_np(parent, from, parent, to, RENAME_EXCL);
#elif defined(__linux__)
    return static_cast<int>(::syscall(SYS_renameat2, parent, from, parent, to, 1 /* RENAME_NOREPLACE */));
#else
    errno = ENOSYS;
    return -1;
#endif
}

inline bool random_hex(std::string& out) {
    unsigned char bytes[8];
    const int fd = ::open("/dev/urandom", O_RDONLY | O_CLOEXEC);
    if (fd < 0) return false;
    size_t got = 0;
    while (got < sizeof(bytes)) {
        const ssize_t n = ::read(fd, bytes + got, sizeof(bytes) - got);
        if (n < 0 && errno == EINTR) continue;
        if (n <= 0) break;
        got += static_cast<size_t>(n);
    }
    ::close(fd);
    if (got != sizeof(bytes)) return false;
    static const char digits[] = "0123456789abcdef";
    out.clear();
    for (const unsigned char b : bytes) {
        out += digits[b >> 4];
        out += digits[b & 15];
    }
    return true;
}

// The staging file of one upload. Removes it on every path out unless it was
// published, and only while the name still refers to the file it created.
class Staging {
    int parent_;
    std::string name_;
    safe_delete::Fd file_;
    struct stat identity_{};
public:
    Staging(int parent) : parent_(parent) {}
    ~Staging() { discard(); }
    Staging(const Staging&) = delete;
    Staging& operator=(const Staging&) = delete;

    bool create() {
        for (int attempt = 0; attempt < 4; ++attempt) {
            std::string id;
            if (!random_hex(id)) return false;
            std::string name = std::string(STAGING_PREFIX) + id + ".part";
            safe_delete::Fd file(::openat(parent_, name.c_str(),
                                          O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW | O_CLOEXEC, 0660));
            if (file.get() < 0) {
                if (errno == EEXIST) continue;
                return false;
            }
            if (::fstat(file.get(), &identity_) != 0) {
                ::unlinkat(parent_, name.c_str(), 0);
                return false;
            }
            file_ = std::move(file);
            name_ = std::move(name);
            return true;
        }
        return false;
    }

    int fd() const { return file_.get(); }
    const std::string& name() const { return name_; }

    // The staging name still refers to the file this upload created.
    bool intact() const {
        struct stat current{};
        return !name_.empty() && ::fstatat(parent_, name_.c_str(), &current, AT_SYMLINK_NOFOLLOW) == 0 &&
               safe_delete::same_entry(identity_, current);
    }

    void published() { name_.clear(); file_.reset(); }

    void discard() {
        file_.reset();
        if (intact()) ::unlinkat(parent_, name_.c_str(), 0);
        name_.clear();
    }
};

inline void send_ok(int fd, const char* status, std::uint64_t size, bool with_size) {
    std::string reply = "{\"status\":\"";
    reply += status;
    reply += "\"";
    if (with_size) {
        reply += ",\"size\":";
        reply += std::to_string(size);
    }
    reply += "}\n";
    file_read::send_all(fd, reply.data(), reply.size());
}

inline bool write_all(int fd, const char* p, size_t left) {
    while (left > 0) {
        const ssize_t n = ::write(fd, p, left);
        if (n < 0 && errno == EINTR) continue;
        if (n <= 0) return false;
        p += n;
        left -= static_cast<size_t>(n);
    }
    return true;
}

// Checks `target` and walks `walk` to its parent folder, one component at a
// time from the pinned scan root with O_NOFOLLOW. `name` is the last
// component. On failure the reply is already sent.
inline bool reach_parent(int fd, const std::string& target, safe_delete::Walk& walk,
                         safe_delete::Result& result, std::string& name) {
    using file_read::send_error;
    if (g_scan_root.fd.get() < 0) {
        send_error(fd, "no_scan_root", "No completed scan to upload into");
        return false;
    }
    if (!g_scan_root.unchanged()) {
        send_error(fd, "scan_root_changed", "Scan root changed; rescan before uploading");
        return false;
    }
    std::vector<std::string> components;
    if (!file_read::relative_components(g_scan_root.path, target, cfg::MAX_DEPTH, components) ||
        components.empty()) {
        send_error(fd, "invalid_path", "Upload target must be strictly inside the scan root");
        return false;
    }
    name = components.back();
    if (name.size() > MAX_NAME_BYTES || name.rfind(STAGING_PREFIX, 0) == 0) {
        send_error(fd, "invalid_name", "This file name cannot be used on the phone");
        return false;
    }
    for (size_t i = 0; i + 1 < components.size(); ++i) {
        struct stat expected{};
        if (::fstatat(walk.parent(), components[i].c_str(), &expected, AT_SYMLINK_NOFOLLOW) != 0 ||
            !S_ISDIR(expected.st_mode) || !walk.descend(components[i], expected, result)) {
            send_error(fd, "folder_unavailable", "The folder is no longer the scanned folder");
            return false;
        }
    }
    return true;
}

inline void handle(int fd, const std::string& args) {
    using file_read::send_error;
    const size_t space = args.find(' ');
    const size_t second = space == std::string::npos ? space : args.find(' ', space + 1);
    std::uint64_t size = 0;
    std::uint64_t mtime = 0;
    const std::string mtime_text = second == std::string::npos ? "" : args.substr(space + 1, second - space - 1);
    const bool keep_time = mtime_text != "-";
    if (second == std::string::npos || !parse_size(args.substr(0, space), size) ||
        (keep_time && (!parse_size(mtime_text, mtime) || mtime > INT64_MAX))) {
        send_error(fd, "invalid_request", "Upload needs a size, a time and a target path");
        return;
    }
    if (size > MAX_UPLOAD_BYTES) {
        send_error(fd, "too_large", "The file is larger than one upload allows");
        return;
    }
    const std::string target = args.substr(second + 1);
    safe_delete::Result result;
    safe_delete::Walk walk(g_scan_root);
    std::string name;
    if (!reach_parent(fd, target, walk, result, name)) return;
    struct stat existing{};
    if (::fstatat(walk.parent(), name.c_str(), &existing, AT_SYMLINK_NOFOLLOW) == 0) {
        send_error(fd, "exists", "A file with this name already exists");
        return;
    }
    if (errno != ENOENT) {
        send_error(fd, "folder_unavailable", "The folder cannot be written");
        return;
    }
    struct statvfs volume{};
    if (::fstatvfs(walk.parent(), &volume) != 0) {
        send_error(fd, "folder_unavailable", "The folder cannot be written");
        return;
    }
    const std::uint64_t free_bytes = static_cast<std::uint64_t>(volume.f_bavail) * volume.f_frsize;
    if (free_bytes < FREE_SPACE_RESERVE || size > free_bytes - FREE_SPACE_RESERVE) {
        send_error(fd, "no_space", "Not enough free space on the phone");
        return;
    }

    Staging staging(walk.parent());
    if (!staging.create()) {
        send_error(fd, "folder_unavailable", "The folder cannot be written");
        return;
    }
    send_ok(fd, "ready", 0, false);

    // The host closing the connection or going quiet past the receive
    // timeout ends the upload; the staging file is then removed.
    std::uint64_t remaining = size;
    char buffer[256 * 1024];
    while (remaining > 0) {
        size_t chunk = sizeof(buffer);
        if (static_cast<std::uint64_t>(chunk) > remaining) chunk = static_cast<size_t>(remaining);
        const ssize_t n = ::recv(fd, buffer, chunk, 0);
        if (n < 0 && errno == EINTR) continue;
        if (n <= 0) return;
        if (!write_all(staging.fd(), buffer, static_cast<size_t>(n))) {
            send_error(fd, "write_failed", "Writing the file on the phone failed");
            return;
        }
        remaining -= static_cast<std::uint64_t>(n);
    }
    if (keep_time) {
        // The phone copy keeps the computer file's date, so galleries sort it
        // where it belongs. A filesystem that refuses still gets the file.
        const struct timespec times[2] = {{0, UTIME_OMIT}, {static_cast<time_t>(mtime), 0}};
        ::futimens(staging.fd(), times);
    }
    struct stat written{};
    if (::fsync(staging.fd()) != 0 || ::fstat(staging.fd(), &written) != 0 ||
        static_cast<std::uint64_t>(written.st_size) != size) {
        send_error(fd, "write_failed", "Writing the file on the phone failed");
        return;
    }
    if (!walk.unchanged(result) || !staging.intact()) {
        send_error(fd, "folder_unavailable", "The folder changed during the upload");
        return;
    }
    if (rename_no_replace(walk.parent(), staging.name().c_str(), name.c_str()) != 0) {
        if (errno == EEXIST || errno == ENOTEMPTY) {
            send_error(fd, "exists", "A file with this name appeared during the upload");
        } else if (errno == EINVAL || errno == ENOSYS || errno == ENOTSUP || errno == EOPNOTSUPP) {
            send_error(fd, "unsupported", "This phone cannot add files without risking a replace");
        } else {
            send_error(fd, "write_failed", "Publishing the file on the phone failed");
        }
        return;
    }
    staging.published();
    send_ok(fd, "ok", size, true);
}

// MKDIR: creates one new folder; an existing name is refused, never reused.
inline void handle_mkdir(int fd, const std::string& target) {
    using file_read::send_error;
    safe_delete::Result result;
    safe_delete::Walk walk(g_scan_root);
    std::string name;
    if (!reach_parent(fd, target, walk, result, name)) return;
    if (!walk.unchanged(result)) {
        send_error(fd, "folder_unavailable", "The folder changed; rescan and retry");
        return;
    }
    // mkdirat never follows a link in the last component: any existing entry,
    // a link included, fails with EEXIST.
    if (::mkdirat(walk.parent(), name.c_str(), 0770) != 0) {
        if (errno == EEXIST) {
            send_error(fd, "exists", "A file or folder with this name already exists");
        } else if (errno == ENOSPC || errno == EDQUOT) {
            send_error(fd, "no_space", "Not enough free space on the phone");
        } else {
            send_error(fd, "folder_unavailable", "The folder cannot be written");
        }
        return;
    }
    send_ok(fd, "ok", 0, false);
}

} // namespace file_write
