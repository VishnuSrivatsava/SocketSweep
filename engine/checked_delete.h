#pragma once

// Checked deletion (additive capability `checked_delete_v1`, protocol 6 / stream 2).
//
// Command line (bounded to cfg::MAX_COMMAND_BYTES):
//   DELETE_CHECKED <target>\n
//
// Framed requests (4-byte big-endian length, 1..=131072 bytes):
//   Target frame:
//     File: F <size> <mtime> <mtime_nsec|-> <dev> <ino>\n
//     Dir:  D <dev> <ino> <mtime> <mtime_nsec|-> <check_mtime:0|1> <total_entries>\n
//
//   File flow:
//     Daemon verifies target under the pinned root, re-verifies exact identity
//     immediately before unlinkat (never recursing), and replies one JSON line:
//       {"status":"ok","message":"Deleted 1 items"}\n
//       {"status":"error","message":"..."}\n
//
//   Directory flow (two-pass desktop-streamed DFS; zero retained daemon manifest):
//     Daemon verifies the target directory and replies {"status":"ok"}\n.
//     Pass 1 (read-only preflight) and Pass 2 (re-streamed serial post-order
//     removal) both send each directory's direct children in pre-order DFS:
//       0..N batch frames of 1..=128 lines:
//         f <size> <mtime> <mtime_nsec|-> <dev> <ino> <hex_name>\n
//         d <mtime> <mtime_nsec|-> <check_mtime:0|1> <dev> <ino> <hex_name>\n
//       followed by one end-of-directory frame:
//         E\n
//     After each intermediate directory in Pass 1/2, daemon replies
//       {"status":"ok"}\n
//     After the final directory of Pass 1, daemon replies
//       {"status":"preflight_ok"}\n
//     After the final directory of Pass 2, daemon replies
//       {"status":"ok","message":"Deleted <N> items"}\n
//     Any mismatch or bound violation immediately replies {"status":"error",...}\n.

#include <algorithm>
#include <cerrno>
#include <chrono>
#include <cstdint>
#include <cstring>
#include <limits>
#include <string>
#include <type_traits>
#include <unordered_map>
#include <utility>
#include <vector>
#include <dirent.h>
#include <fcntl.h>
#include <poll.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <unistd.h>

#include "safe_delete.h"

namespace checked_delete {

constexpr size_t MAX_FRAME_BYTES = 128 * 1024;
constexpr size_t MAX_BATCH_ENTRIES = 128;
constexpr size_t MAX_DIR_ENTRIES = 100000;
constexpr uint64_t MAX_CHECKED_ENTRIES = 2000000;
constexpr size_t MAX_DIR_BYTES = 16 * 1024 * 1024;
constexpr size_t MAX_STACK_BYTES = 32 * 1024 * 1024;
constexpr size_t MAX_NAME_BYTES = 255;

inline uint64_t stat_dev_u64(const struct stat& info) {
    using U = std::make_unsigned<dev_t>::type;
    return static_cast<uint64_t>(static_cast<U>(info.st_dev));
}

inline uint64_t stat_ino_u64(const struct stat& info) {
    using U = std::make_unsigned<ino_t>::type;
    return static_cast<uint64_t>(static_cast<U>(info.st_ino));
}

inline int64_t stat_mtime_nsec(const struct stat& info) {
#if defined(__APPLE__)
    return static_cast<int64_t>(info.st_mtimespec.tv_nsec);
#else
    return static_cast<int64_t>(info.st_mtim.tv_nsec);
#endif
}

struct Spec {
    bool is_dir = false;
    uint64_t size = 0;
    int64_t mtime = 0;
    int64_t mtime_nsec = 0;
    bool has_mtime_nsec = false;
    bool check_mtime = true;
    uint64_t dev = 0;
    uint64_t ino = 0;
};

struct ExpectedEntry {
    Spec spec;
    bool seen = false;
};

struct SubdirSpec {
    std::string name;
    Spec spec;
};

inline bool matches_file(const safe_delete::Root& root, const struct stat& actual, const Spec& exp) {
    return S_ISREG(actual.st_mode)
        && actual.st_dev == root.identity.st_dev
        && stat_dev_u64(actual) == exp.dev
        && stat_ino_u64(actual) == exp.ino
        && actual.st_size >= 0
        && static_cast<uint64_t>(actual.st_size) == exp.size
        && static_cast<int64_t>(actual.st_mtime) == exp.mtime
        && (!exp.has_mtime_nsec || stat_mtime_nsec(actual) == exp.mtime_nsec);
}

inline bool matches_dir(const safe_delete::Root& root, const struct stat& actual, const Spec& exp, bool check_mtime) {
    return S_ISDIR(actual.st_mode)
        && actual.st_dev == root.identity.st_dev
        && stat_dev_u64(actual) == exp.dev
        && stat_ino_u64(actual) == exp.ino
        && (!check_mtime || (static_cast<int64_t>(actual.st_mtime) == exp.mtime
            && (!exp.has_mtime_nsec || stat_mtime_nsec(actual) == exp.mtime_nsec)));
}

inline bool parse_u64(const std::string& text, uint64_t& value) {
    if (text.empty() || text.size() > 20) return false;
    uint64_t acc = 0;
    for (char c : text) {
        if (c < '0' || c > '9') return false;
        const uint64_t digit = static_cast<uint64_t>(c - '0');
        if (acc > (std::numeric_limits<uint64_t>::max() - digit) / 10) return false;
        acc = acc * 10 + digit;
    }
    value = acc;
    return true;
}

inline bool parse_i64(const std::string& text, int64_t& value) {
    if (text.empty()) return false;
    const bool negative = text[0] == '-';
    const std::string digits = negative ? text.substr(1) : text;
    uint64_t magnitude = 0;
    if (!parse_u64(digits, magnitude)) return false;
    if (negative) {
        constexpr uint64_t max_neg = static_cast<uint64_t>(std::numeric_limits<int64_t>::max()) + 1;
        if (magnitude > max_neg) return false;
        value = magnitude == max_neg
            ? std::numeric_limits<int64_t>::min()
            : -static_cast<int64_t>(magnitude);
    } else {
        if (magnitude > static_cast<uint64_t>(std::numeric_limits<int64_t>::max())) return false;
        value = static_cast<int64_t>(magnitude);
    }
    return true;
}

inline bool parse_nsec(const std::string& text, int64_t& value, bool& present) {
    if (text == "-") {
        value = 0;
        present = false;
        return true;
    }
    if (!parse_i64(text, value) || value < 0 || value > 999999999) return false;
    present = true;
    return true;
}

inline int hex_nibble(char c) {
    if (c >= '0' && c <= '9') return c - '0';
    if (c >= 'a' && c <= 'f') return c - 'a' + 10;
    return -1;
}

inline bool decode_name_hex(const std::string& hex, std::string& name) {
    if (hex.empty() || hex.size() % 2 != 0 || hex.size() > MAX_NAME_BYTES * 2) return false;
    name.clear();
    name.reserve(hex.size() / 2);
    for (size_t i = 0; i < hex.size(); i += 2) {
        const int hi = hex_nibble(hex[i]);
        const int lo = hex_nibble(hex[i + 1]);
        if (hi < 0 || lo < 0) return false;
        const char ch = static_cast<char>((hi << 4) | lo);
        if (ch == '\0' || ch == '/') return false;
        name.push_back(ch);
    }
    return !name.empty() && name != "." && name != "..";
}

inline bool split_exact(const std::string& line, std::vector<std::string>& tokens) {
    tokens.clear();
    size_t at = 0;
    while (at < line.size()) {
        const size_t space = line.find(' ', at);
        const size_t stop = space == std::string::npos ? line.size() : space;
        if (stop == at) return false;
        tokens.push_back(line.substr(at, stop - at));
        if (space == std::string::npos) break;
        at = space + 1;
        if (at == line.size()) return false;
    }
    return !tokens.empty();
}

inline bool read_exact_deadline(int fd, char* dst, size_t len,
                                std::chrono::steady_clock::time_point deadline) {
    size_t got = 0;
    while (got < len) {
        const auto now = std::chrono::steady_clock::now();
        if (now >= deadline) return false;
        const auto rem_ms = std::chrono::duration_cast<std::chrono::milliseconds>(deadline - now).count();
        struct pollfd pfd { fd, POLLIN, 0 };
        const int ready = ::poll(&pfd, 1, static_cast<int>(std::max<int64_t>(rem_ms, 1)));
        if (ready < 0 && errno == EINTR) continue;
        if (ready <= 0) return false;
        const ssize_t n = ::recv(fd, dst + got, len - got, MSG_DONTWAIT);
        if (n < 0 && (errno == EINTR || errno == EAGAIN || errno == EWOULDBLOCK)) continue;
        if (n <= 0) return false;
        got += static_cast<size_t>(n);
    }
    return true;
}

inline bool recv_frame(int fd, std::string& frame, int timeout_sec) {
    const auto deadline = std::chrono::steady_clock::now() + std::chrono::seconds(timeout_sec);
    uint8_t header[4];
    if (!read_exact_deadline(fd, reinterpret_cast<char*>(header), 4, deadline)) return false;
    const uint32_t length = (static_cast<uint32_t>(header[0]) << 24)
        | (static_cast<uint32_t>(header[1]) << 16)
        | (static_cast<uint32_t>(header[2]) << 8)
        | static_cast<uint32_t>(header[3]);
    if (length == 0 || length > MAX_FRAME_BYTES) return false;
    frame.assign(length, '\0');
    return read_exact_deadline(fd, &frame[0], length, deadline);
}

inline bool send_json_line(int fd, const std::string& line) {
    const char* p = line.data();
    size_t left = line.size();
    while (left > 0) {
        const ssize_t n = ::send(fd, p, left, MSG_NOSIGNAL);
        if (n < 0 && errno == EINTR) continue;
        if (n <= 0) return false;
        p += n;
        left -= static_cast<size_t>(n);
    }
    return true;
}

inline bool fail_json(int fd, const std::string& message, uintmax_t removed = 0) {
    std::string out = "{\"status\":\"error\",\"message\":\"";
    for (unsigned char c : message) {
        if (c == '"') out += "\\\"";
        else if (c == '\\') out += "\\\\";
        else if (c < 0x20) {
            static const char hex[] = "0123456789abcdef";
            out += "\\u00";
            out.push_back(hex[c >> 4]);
            out.push_back(hex[c & 0xf]);
        } else {
            out.push_back(static_cast<char>(c));
        }
    }
    if (removed > 0) {
        out += "; some items were removed. Rescan before trying again";
    }
    out += "\"}\n";
    send_json_line(fd, out);
    return false;
}

inline bool parse_target_frame(const std::string& frame, Spec& spec, uint64_t& total_entries) {
    if (frame.empty() || frame.back() != '\n') return false;
    const std::string line = frame.substr(0, frame.size() - 1);
    if (line.find('\n') != std::string::npos || line.find('\r') != std::string::npos ||
        line.find('\0') != std::string::npos) return false;
    std::vector<std::string> tok;
    if (!split_exact(line, tok)) return false;
    spec = Spec{};
    total_entries = 0;
    if (tok[0] == "F" && tok.size() == 6) {
        spec.is_dir = false;
        return parse_u64(tok[1], spec.size)
            && parse_i64(tok[2], spec.mtime)
            && parse_nsec(tok[3], spec.mtime_nsec, spec.has_mtime_nsec)
            && parse_u64(tok[4], spec.dev)
            && parse_u64(tok[5], spec.ino)
            && spec.ino != 0;
    }
    if (tok[0] == "D" && tok.size() == 7) {
        spec.is_dir = true;
        if (tok[5] != "0" && tok[5] != "1") return false;
        spec.check_mtime = tok[5] == "1";
        return parse_u64(tok[1], spec.dev)
            && parse_u64(tok[2], spec.ino)
            && spec.ino != 0
            && parse_i64(tok[3], spec.mtime)
            && parse_nsec(tok[4], spec.mtime_nsec, spec.has_mtime_nsec)
            && parse_u64(tok[6], total_entries)
            && total_entries <= MAX_CHECKED_ENTRIES;
    }
    return false;
}

inline bool split_components(const safe_delete::Root& root, const std::string& target,
                             int max_depth, std::vector<std::string>& components,
                             safe_delete::Result& result) {
    components.clear();
    if (root.fd.get() < 0) return result.fail("No scan performed yet; cannot validate delete target");
    std::string prefix = root.path;
    if (prefix.back() != '/') prefix += '/';
    if (target.compare(0, prefix.size(), prefix) != 0 || target.size() <= prefix.size()) {
        return result.fail("Delete target must be strictly inside the scan root");
    }
    size_t start = prefix.size();
    while (start <= target.size()) {
        size_t end = target.find('/', start);
        if (end == std::string::npos) end = target.size();
        std::string component = target.substr(start, end - start);
        if (component.empty() || component == "." || component == ".." ||
            component.find('\0') != std::string::npos ||
            components.size() >= static_cast<size_t>(max_depth)) {
            return result.fail("Invalid delete path component");
        }
        components.push_back(std::move(component));
        if (end == target.size()) break;
        start = end + 1;
    }
    return !components.empty();
}

inline bool read_expected_dir(int fd, int timeout_sec, uint64_t total_entries,
                              uint64_t& pass_entries,
                              std::unordered_map<std::string, ExpectedEntry>& expected,
                              std::vector<std::string>& subdir_order,
                              std::vector<std::string>& file_order,
                              std::string& error) {
    expected.clear();
    subdir_order.clear();
    file_order.clear();
    size_t dir_bytes = 0;
    std::string frame;
    std::vector<std::string> tok;
    for (;;) {
        if (!recv_frame(fd, frame, timeout_sec)) {
            error = "Invalid or timed-out delete manifest frame";
            return false;
        }
        if (frame == "E\n") return true;
        if (frame.back() != '\n') {
            error = "Malformed delete manifest frame";
            return false;
        }
        size_t pos = 0;
        size_t batch_count = 0;
        while (pos < frame.size()) {
            const size_t nl = frame.find('\n', pos);
            if (nl == std::string::npos) {
                error = "Malformed delete manifest line";
                return false;
            }
            const std::string line = frame.substr(pos, nl - pos);
            pos = nl + 1;
            if (++batch_count > MAX_BATCH_ENTRIES || !split_exact(line, tok)) {
                error = "Invalid delete manifest batch";
                return false;
            }
            Spec spec;
            std::string name;
            bool parsed = false;
            if (tok[0] == "f" && tok.size() == 7) {
                spec.is_dir = false;
                parsed = parse_u64(tok[1], spec.size)
                    && parse_i64(tok[2], spec.mtime)
                    && parse_nsec(tok[3], spec.mtime_nsec, spec.has_mtime_nsec)
                    && parse_u64(tok[4], spec.dev)
                    && parse_u64(tok[5], spec.ino)
                    && spec.ino != 0
                    && decode_name_hex(tok[6], name);
            } else if (tok[0] == "d" && tok.size() == 7) {
                spec.is_dir = true;
                if (tok[3] == "0" || tok[3] == "1") {
                    spec.check_mtime = tok[3] == "1";
                    parsed = parse_i64(tok[1], spec.mtime)
                        && parse_nsec(tok[2], spec.mtime_nsec, spec.has_mtime_nsec)
                        && parse_u64(tok[4], spec.dev)
                        && parse_u64(tok[5], spec.ino)
                        && spec.ino != 0
                        && decode_name_hex(tok[6], name);
                }
            }
            if (!parsed) {
                error = "Invalid delete manifest entry";
                return false;
            }
            if (expected.size() >= MAX_DIR_ENTRIES || pass_entries >= total_entries ||
                pass_entries >= MAX_CHECKED_ENTRIES) {
                error = "Delete manifest exceeds safety limits";
                return false;
            }
            const size_t cost = sizeof(ExpectedEntry) + name.capacity() + 96;
            if (cost > MAX_DIR_BYTES || dir_bytes > MAX_DIR_BYTES - cost) {
                error = "Directory manifest exceeds memory limit; delete smaller folders or rescan";
                return false;
            }
            if (!expected.emplace(name, ExpectedEntry{spec, false}).second) {
                error = "Duplicate entry in delete manifest";
                return false;
            }
            dir_bytes += cost;
            ++pass_entries;
            if (spec.is_dir) subdir_order.push_back(name);
            else file_order.push_back(name);
        }
        if (batch_count == 0) {
            error = "Empty delete manifest batch";
            return false;
        }
    }
}

inline bool verify_live_dir(const safe_delete::Root& root, int dir_fd,
                            std::unordered_map<std::string, ExpectedEntry>& expected,
                            safe_delete::Result& result) {
    safe_delete::Fd listing_fd(::openat(dir_fd, ".", O_RDONLY | O_DIRECTORY | O_CLOEXEC));
    if (listing_fd.get() < 0) return result.system_error();
    DIR* listing = ::fdopendir(listing_fd.get());
    if (!listing) return result.system_error();
    listing_fd.release();
    size_t matched = 0;
    bool ok = true;
    while (ok) {
        errno = 0;
        const struct dirent* entry = ::readdir(listing);
        if (!entry) {
            if (errno != 0) ok = result.system_error();
            break;
        }
        const std::string name = entry->d_name;
        if (name == "." || name == "..") continue;
        auto it = expected.find(name);
        if (it == expected.end()) {
            ok = result.fail("Folder contents changed since the scan; rescan before deleting");
            break;
        }
        if (it->second.seen) {
            ok = result.fail("Folder listed a duplicate entry; rescan before deleting");
            break;
        }
        it->second.seen = true;
        struct stat actual{};
        if (::fstatat(dir_fd, name.c_str(), &actual, AT_SYMLINK_NOFOLLOW) != 0) {
            ok = result.fail("Entry vanished or became unreadable since the scan; rescan before deleting");
            break;
        }
        const Spec& spec = it->second.spec;
        if (spec.is_dir) {
            if (!matches_dir(root, actual, spec, spec.check_mtime)) {
                ok = result.fail("Subfolder changed since the scan; rescan before deleting");
                break;
            }
        } else if (!matches_file(root, actual, spec)) {
            ok = result.fail("File changed since the scan; rescan before deleting");
            break;
        }
        ++matched;
    }
    ::closedir(listing);
    if (ok && matched != expected.size()) {
        return result.fail("Folder contents changed since the scan; rescan before deleting");
    }
    return ok;
}

inline size_t subdir_cost(const SubdirSpec& sub) {
    return sizeof(SubdirSpec) + sub.name.capacity() + 64;
}

inline bool charge_stack(std::vector<SubdirSpec>& list, size_t& stack_bytes, std::string& error) {
    size_t add = 0;
    for (const auto& sub : list) {
        const size_t c = subdir_cost(sub);
        if (c > MAX_STACK_BYTES || add > MAX_STACK_BYTES - c) {
            error = "Directory tree exceeds delete stack limit";
            return false;
        }
        add += c;
    }
    if (add > MAX_STACK_BYTES - stack_bytes) {
        error = "Directory tree exceeds delete stack limit";
        return false;
    }
    stack_bytes += add;
    return true;
}

inline void release_stack(std::vector<SubdirSpec>& list, size_t& stack_bytes) {
    for (const auto& sub : list) {
        const size_t c = subdir_cost(sub);
        stack_bytes = stack_bytes > c ? stack_bytes - c : 0;
    }
    list.clear();
}

struct Frame {
    safe_delete::parallel::Link opened;
    Spec spec;
    std::vector<SubdirSpec> pending;
    size_t next_subdir = 0;
    bool mutated = false;
    bool loaded = false;
};

inline bool run_directory(int fd, const safe_delete::Root& root,
                          const safe_delete::parallel::Link& target_link,
                          const Spec& target_spec, uint64_t total_entries,
                          size_t target_depth, int max_depth, int timeout_sec) {
    if (!send_json_line(fd, "{\"status\":\"ok\"}\n")) return false;

    auto run_pass = [&](bool delete_mode, uintmax_t& removed, std::string& error) -> bool {
        std::vector<Frame> stack;
        stack.push_back({target_link, target_spec, {}, 0, false, false});
        size_t stack_bytes = 0;
        uint64_t pass_entries = 0;
        std::unordered_map<std::string, ExpectedEntry> expected;
        std::vector<std::string> subdir_order;
        std::vector<std::string> file_order;
        safe_delete::Result res;

        auto cleanup_stack = [&]() {
            for (auto& frame : stack) release_stack(frame.pending, stack_bytes);
            stack.clear();
        };

        while (!stack.empty()) {
            Frame& cur = stack.back();
            if (!cur.loaded) {
                if (!safe_delete::parallel::unchanged(root, cur.opened.get(), res)) {
                    error = res.error;
                    cleanup_stack();
                    return false;
                }
                struct stat live_dir{};
                if (::fstat(cur.opened->fd.get(), &live_dir) != 0 ||
                    !matches_dir(root, live_dir, cur.spec, cur.spec.check_mtime)) {
                    error = "Folder changed since the scan; rescan before deleting";
                    cleanup_stack();
                    return false;
                }
                if (!read_expected_dir(fd, timeout_sec, total_entries, pass_entries,
                                       expected, subdir_order, file_order, error)) {
                    cleanup_stack();
                    return false;
                }
                if (!safe_delete::parallel::unchanged(root, cur.opened.get(), res) ||
                    !verify_live_dir(root, cur.opened->fd.get(), expected, res)) {
                    error = res.error;
                    cleanup_stack();
                    return false;
                }
                if (delete_mode) {
                    for (const auto& fname : file_order) {
                        const auto& fspec = expected.at(fname).spec;
                        if (!safe_delete::parallel::unchanged(root, cur.opened.get(), res)) {
                            error = res.error;
                            cleanup_stack();
                            return false;
                        }
                        struct stat fstat_now{};
                        if (::fstatat(cur.opened->fd.get(), fname.c_str(), &fstat_now, AT_SYMLINK_NOFOLLOW) != 0 ||
                            !matches_file(root, fstat_now, fspec)) {
                            error = "File changed during deletion; rescan before trying again";
                            cleanup_stack();
                            return false;
                        }
                        if (::unlinkat(cur.opened->fd.get(), fname.c_str(), 0) != 0) {
                            error = std::strerror(errno);
                            cleanup_stack();
                            return false;
                        }
                        ++removed;
                        cur.mutated = true;
                    }
                }
                std::vector<SubdirSpec> subs;
                subs.reserve(subdir_order.size());
                for (const auto& sname : subdir_order) {
                    subs.push_back({sname, expected.at(sname).spec});
                }
                expected.clear();
                file_order.clear();
                subdir_order.clear();
                if (!charge_stack(subs, stack_bytes, error)) {
                    cleanup_stack();
                    return false;
                }
                cur.pending = std::move(subs);
                cur.loaded = true;
            }

            bool popped_any = false;
            while (!stack.empty() && stack.back().next_subdir >= stack.back().pending.size()) {
                Frame done = std::move(stack.back());
                stack.pop_back();
                release_stack(done.pending, stack_bytes);
                if (delete_mode) {
                    const safe_delete::parallel::Opened* parent = done.opened->parent.get();
                    const int parent_fd = safe_delete::parallel::fd_of(root, parent);
                    if (!safe_delete::parallel::unchanged(root, parent, res)) {
                        error = res.error;
                        cleanup_stack();
                        return false;
                    }
                    struct stat cur_dir{};
                    if (::fstatat(parent_fd, done.opened->name.c_str(), &cur_dir, AT_SYMLINK_NOFOLLOW) != 0 ||
                        !matches_dir(root, cur_dir, done.spec, !done.mutated && done.spec.check_mtime)) {
                        error = "Folder changed during deletion; rescan before trying again";
                        cleanup_stack();
                        return false;
                    }
                    if (::unlinkat(parent_fd, done.opened->name.c_str(), AT_REMOVEDIR) != 0) {
                        error = std::strerror(errno);
                        cleanup_stack();
                        return false;
                    }
                    ++removed;
                    if (!stack.empty()) stack.back().mutated = true;
                }
                popped_any = true;
            }
            (void)popped_any;

            if (stack.empty()) {
                if (pass_entries != total_entries) {
                    error = "Delete manifest entry count mismatch";
                    return false;
                }
                return true;
            }

            if (!send_json_line(fd, "{\"status\":\"ok\"}\n")) {
                error = "Connection closed during checked deletion";
                cleanup_stack();
                return false;
            }

            // Descend to the next sibling subdirectory in exact pre-order DFS.
            Frame& parent_frame = stack.back();
            const SubdirSpec next = parent_frame.pending[parent_frame.next_subdir++];
            if (target_depth + stack.size() > static_cast<size_t>(max_depth)) {
                error = "Deletion depth limit reached";
                cleanup_stack();
                return false;
            }
            struct stat sub_stat{};
            if (::fstatat(parent_frame.opened->fd.get(), next.name.c_str(), &sub_stat, AT_SYMLINK_NOFOLLOW) != 0 ||
                !matches_dir(root, sub_stat, next.spec, next.spec.check_mtime)) {
                error = "Subfolder changed since the scan; rescan before deleting";
                cleanup_stack();
                return false;
            }
            auto opened = safe_delete::parallel::open_child(root, parent_frame.opened, next.name, sub_stat, res);
            if (!opened) {
                error = res.error;
                cleanup_stack();
                return false;
            }
            stack.push_back({std::move(opened), next.spec, {}, 0, false, false});
        }
        return true;
    };

    uintmax_t removed = 0;
    std::string error;
    if (!run_pass(false, removed, error)) {
        return fail_json(fd, error, 0);
    }
    if (!send_json_line(fd, "{\"status\":\"preflight_ok\"}\n")) return false;
    if (!run_pass(true, removed, error)) {
        return fail_json(fd, error, removed);
    }
    return send_json_line(fd, "{\"status\":\"ok\",\"message\":\"Deleted " + std::to_string(removed) + " items\"}\n");
}

inline void handle(int fd, const safe_delete::Root& root, const std::string& target,
                   int max_depth, int timeout_sec) {
    safe_delete::Result result;
    std::vector<std::string> components;
    if (!split_components(root, target, max_depth, components, result)) {
        fail_json(fd, result.error);
        return;
    }
    std::string frame;
    if (!recv_frame(fd, frame, timeout_sec)) {
        fail_json(fd, "Invalid or missing delete target specification");
        return;
    }
    Spec spec;
    uint64_t total_entries = 0;
    if (!parse_target_frame(frame, spec, total_entries)) {
        fail_json(fd, "Invalid delete target specification");
        return;
    }
    safe_delete::parallel::Link parent;
    for (size_t i = 0; i + 1 < components.size(); ++i) {
        struct stat expected{};
        if (::fstatat(safe_delete::parallel::fd_of(root, parent.get()), components[i].c_str(),
                      &expected, AT_SYMLINK_NOFOLLOW) != 0) {
            result.system_error();
            fail_json(fd, result.error);
            return;
        }
        if (!S_ISDIR(expected.st_mode)) {
            fail_json(fd, "Delete parent must be a directory, not a symlink");
            return;
        }
        parent = safe_delete::parallel::open_child(root, parent, components[i], expected, result);
        if (!parent) {
            fail_json(fd, result.error);
            return;
        }
    }
    const int parent_fd = safe_delete::parallel::fd_of(root, parent.get());
    const std::string& leaf = components.back();
    if (!safe_delete::parallel::unchanged(root, parent.get(), result)) {
        fail_json(fd, result.error);
        return;
    }
    struct stat actual{};
    if (::fstatat(parent_fd, leaf.c_str(), &actual, AT_SYMLINK_NOFOLLOW) != 0) {
        result.system_error();
        fail_json(fd, result.error);
        return;
    }
    if (!spec.is_dir) {
        if (!matches_file(root, actual, spec)) {
            fail_json(fd, "File changed or was replaced since the scan; rescan before deleting");
            return;
        }
        if (!safe_delete::parallel::unchanged(root, parent.get(), result)) {
            fail_json(fd, result.error);
            return;
        }
        struct stat confirm{};
        if (::fstatat(parent_fd, leaf.c_str(), &confirm, AT_SYMLINK_NOFOLLOW) != 0 ||
            !matches_file(root, confirm, spec)) {
            fail_json(fd, "File changed during deletion; rescan before deleting");
            return;
        }
        if (::unlinkat(parent_fd, leaf.c_str(), 0) != 0) {
            result.system_error();
            fail_json(fd, result.error);
            return;
        }
        send_json_line(fd, "{\"status\":\"ok\",\"message\":\"Deleted 1 items\"}\n");
        return;
    }

    if (!matches_dir(root, actual, spec, spec.check_mtime)) {
        fail_json(fd, "Folder changed or was replaced since the scan; rescan before deleting");
        return;
    }
    auto opened = safe_delete::parallel::open_child(root, parent, leaf, actual, result);
    if (!opened) {
        fail_json(fd, result.error);
        return;
    }
    run_directory(fd, root, opened, spec, total_entries, components.size(), max_depth, timeout_sec);
}

} // namespace checked_delete
