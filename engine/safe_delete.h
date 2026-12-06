#pragma once

#include <atomic>
#include <cerrno>
#include <condition_variable>
#include <cstdint>
#include <cstdlib>
#include <cstring>
#include <memory>
#include <mutex>
#include <string>
#include <thread>
#include <utility>
#include <vector>
#include <dirent.h>
#include <fcntl.h>
#include <sys/stat.h>
#include <unistd.h>

// Deterministic race barriers exist only in the host regression-test build.
#ifndef SOCKETSWEEP_DELETE_CHECKPOINT
#define SOCKETSWEEP_DELETE_CHECKPOINT(event, parent, name) ((void)0)
#endif

namespace safe_delete {

class Fd {
    int value_ = -1;
public:
    explicit Fd(int value = -1) : value_(value) {}
    ~Fd() { reset(); }
    Fd(const Fd&) = delete;
    Fd& operator=(const Fd&) = delete;
    Fd(Fd&& other) noexcept : value_(other.release()) {}
    Fd& operator=(Fd&& other) noexcept {
        if (this != &other) reset(other.release());
        return *this;
    }
    int get() const { return value_; }
    int release() { int value = value_; value_ = -1; return value; }
    void reset(int value = -1) {
        if (value_ >= 0) ::close(value_);
        value_ = value;
    }
};

inline bool same_entry(const struct stat& a, const struct stat& b) {
    return a.st_dev == b.st_dev && a.st_ino == b.st_ino &&
           (a.st_mode & S_IFMT) == (b.st_mode & S_IFMT);
}

struct Root {
    Fd fd;
    std::string path;
    struct stat identity{};

    void clear() { fd.reset(); path.clear(); }

    bool open(const std::string& scan_path) {
        clear();
        // Follow the root alias once: /sdcard is normally a symlink. Children
        // are always opened one component at a time with O_NOFOLLOW.
        Fd opened(::open(scan_path.c_str(), O_RDONLY | O_DIRECTORY | O_CLOEXEC));
        if (opened.get() < 0 || ::fstat(opened.get(), &identity) != 0) return false;
        fd = std::move(opened);
        path = scan_path;
        return true;
    }

    bool unchanged() const {
        struct stat current{};
        return fd.get() >= 0 && ::stat(path.c_str(), &current) == 0 &&
               same_entry(identity, current);
    }

    // Resolve metadata only while it still describes this pinned scan root.
    // Deletion continues to use the original path and descriptor, never this
    // resolved string. Reject alias changes before or during resolution.
    bool canonical_path(std::string& resolved) const {
        if (!unchanged()) return false;
        char* canonical = ::realpath(path.c_str(), nullptr);
        if (!canonical) return false;
        SOCKETSWEEP_DELETE_CHECKPOINT("canonical_root", fd.get(), canonical);
        struct stat current{};
        const bool matches = ::stat(canonical, &current) == 0 &&
                             same_entry(identity, current) && unchanged();
        if (matches) resolved = canonical;
        std::free(canonical);
        return matches;
    }

};

struct Result {
    std::uintmax_t removed = 0;
    std::string error;
    bool fail(const char* message) { error = message; return false; }
    bool system_error() { return fail(std::strerror(errno)); }
};

struct Directory {
    Fd fd;
    std::string name;
    struct stat identity;
};

class Walk {
    const Root& root_;
    std::vector<Directory> parents_;
public:
    explicit Walk(const Root& root) : root_(root) {}
    int parent() const { return parents_.empty() ? root_.fd.get() : parents_.back().fd.get(); }

    bool unchanged(Result& result) const {
        if (!root_.unchanged()) return result.fail("Scan root changed; rescan before deleting");
        int parent_fd = root_.fd.get();
        for (const auto& directory : parents_) {
            struct stat named{};
            if (::fstatat(parent_fd, directory.name.c_str(), &named, AT_SYMLINK_NOFOLLOW) != 0 ||
                !same_entry(directory.identity, named)) {
                return result.fail("Directory changed during deletion; rescan before deleting");
            }
            parent_fd = directory.fd.get();
        }
        return true;
    }

    bool descend(const std::string& name, const struct stat& expected, Result& result) {
        if (!unchanged(result)) return false;
        SOCKETSWEEP_DELETE_CHECKPOINT("before_open", parent(), name.c_str());
        Fd opened(::openat(parent(), name.c_str(), O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC));
        if (opened.get() < 0) return result.system_error();
        struct stat actual{};
        if (::fstat(opened.get(), &actual) != 0) return result.system_error();
        if (!same_entry(expected, actual)) return result.fail("Directory replaced during deletion");
        if (actual.st_dev != root_.identity.st_dev) return result.fail("Deletion cannot cross a filesystem boundary");
        parents_.push_back({std::move(opened), name, actual});
        SOCKETSWEEP_DELETE_CHECKPOINT("opened", parent(), name.c_str());
        return unchanged(result);
    }

    Fd ascend() {
        Fd opened = std::move(parents_.back().fd);
        parents_.pop_back();
        return opened;
    }
};

inline bool remove_entry(Walk& walk, const std::string& name, int remaining,
                         bool allow_symlink, Result& result) {
    if (!walk.unchanged(result)) return false;
    struct stat expected{};
    if (::fstatat(walk.parent(), name.c_str(), &expected, AT_SYMLINK_NOFOLLOW) != 0) {
        return result.system_error();
    }
    if (S_ISLNK(expected.st_mode) && !allow_symlink) return result.fail("Delete target is a symlink");

    Fd pinned_directory;
    if (S_ISDIR(expected.st_mode)) {
        if (remaining <= 0) return result.fail("Deletion depth limit reached");
        if (!walk.descend(name, expected, result)) return false;
        // Use a separate descriptor for readdir. fdopendir owns its argument;
        // the walk keeps its own directory handle for all child operations.
        Fd listing_fd(::openat(walk.parent(), ".", O_RDONLY | O_DIRECTORY | O_CLOEXEC));
        if (listing_fd.get() < 0) return result.system_error();
        DIR* listing = ::fdopendir(listing_fd.get());
        if (!listing) return result.system_error();
        listing_fd.release();
        bool ok = true;
        while (ok) {
            errno = 0;
            struct dirent* entry = ::readdir(listing);
            if (!entry) {
                if (errno != 0) ok = result.system_error();
                break;
            }
            const std::string child = entry->d_name;
            if (child == "." || child == "..") continue;
            // Symlinks inside a selected directory are unlinked, never opened.
            ok = remove_entry(walk, child, remaining - 1, true, result);
        }
        ::closedir(listing);
        if (!ok) return false;
        // Keep the directory inode alive through the final identity check and
        // unlink, so removing it cannot make its inode number reusable here.
        pinned_directory = walk.ascend();
    }

    SOCKETSWEEP_DELETE_CHECKPOINT("before_unlink", walk.parent(), name.c_str());
    if (!walk.unchanged(result)) return false;
    struct stat current{};
    if (::fstatat(walk.parent(), name.c_str(), &current, AT_SYMLINK_NOFOLLOW) != 0 ||
        !same_entry(expected, current)) return result.fail("Entry changed during deletion");
    // unlinkat never follows the final symlink, and every parent is an opened
    // directory. Replacing a pathname cannot redirect removal to its target.
    SOCKETSWEEP_DELETE_CHECKPOINT("unlink", walk.parent(), name.c_str());
    if (::unlinkat(walk.parent(), name.c_str(), S_ISDIR(expected.st_mode) ? AT_REMOVEDIR : 0) != 0) {
        return result.system_error();
    }
    ++result.removed;
    return true;
}


// ── Parallel removal ────────────────────────────────────────────────────────
// FUSE serializes unlinks within one directory but not across directories, so
// separate subtrees are emptied concurrently. Every entry gets the same checks
// as the serial walk: the whole opened ancestor chain is re-verified against
// the pinned root before each open and each unlink, directories are opened
// with O_NOFOLLOW and identity-checked, and nothing crosses a filesystem.
//
// Queued work holds the parent's descriptor plus the child's name and
// expected identity; the child is opened only when a worker takes it. A
// directory stays open until its last child finishes, so open descriptors stay
// near threads x depth even for folders with many thousands of subfolders.
namespace parallel {

struct Opened {
    std::shared_ptr<const Opened> parent;  // null: directly below the root
    Fd fd;
    std::string name;
    struct stat identity{};
};
using Link = std::shared_ptr<const Opened>;

inline int fd_of(const Root& root, const Opened* directory) {
    return directory ? directory->fd.get() : root.fd.get();
}

// Same contract as Walk::unchanged: every opened ancestor must still be the
// entry its parent names, all the way up to the unchanged scan root.
inline bool unchanged(const Root& root, const Opened* directory, Result& result) {
    if (!root.unchanged()) return result.fail("Scan root changed; rescan before deleting");
    std::vector<const Opened*> chain;
    for (const Opened* at = directory; at; at = at->parent.get()) chain.push_back(at);
    int parent_fd = root.fd.get();
    for (auto it = chain.rbegin(); it != chain.rend(); ++it) {
        struct stat named{};
        if (::fstatat(parent_fd, (*it)->name.c_str(), &named, AT_SYMLINK_NOFOLLOW) != 0 ||
            !same_entry((*it)->identity, named)) {
            return result.fail("Directory changed during deletion; rescan before deleting");
        }
        parent_fd = (*it)->fd.get();
    }
    return true;
}

// Same checks as Walk::descend.
inline Link open_child(const Root& root, const Link& parent, const std::string& name,
                       const struct stat& expected, Result& result) {
    if (!unchanged(root, parent.get(), result)) return nullptr;
    const int parent_fd = fd_of(root, parent.get());
    SOCKETSWEEP_DELETE_CHECKPOINT("before_open", parent_fd, name.c_str());
    Fd opened(::openat(parent_fd, name.c_str(), O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC));
    if (opened.get() < 0) { result.system_error(); return nullptr; }
    struct stat actual{};
    if (::fstat(opened.get(), &actual) != 0) { result.system_error(); return nullptr; }
    if (!same_entry(expected, actual)) { result.fail("Directory replaced during deletion"); return nullptr; }
    if (actual.st_dev != root.identity.st_dev) {
        result.fail("Deletion cannot cross a filesystem boundary");
        return nullptr;
    }
    auto child = std::make_shared<Opened>();
    child->parent = parent;
    child->fd = std::move(opened);
    child->name = name;
    child->identity = actual;
    SOCKETSWEEP_DELETE_CHECKPOINT("opened", child->fd.get(), name.c_str());
    if (!unchanged(root, child.get(), result)) return nullptr;
    return child;
}

// Same final checks as remove_entry: re-verify the chain and the entry's
// identity, then unlinkat relative to the opened parent (never following).
inline bool unlink_checked(const Root& root, const Opened* parent, const std::string& name,
                           const struct stat& expected, Result& result) {
    const int parent_fd = fd_of(root, parent);
    SOCKETSWEEP_DELETE_CHECKPOINT("before_unlink", parent_fd, name.c_str());
    if (!unchanged(root, parent, result)) return false;
    struct stat current{};
    if (::fstatat(parent_fd, name.c_str(), &current, AT_SYMLINK_NOFOLLOW) != 0 ||
        !same_entry(expected, current)) return result.fail("Entry changed during deletion");
    SOCKETSWEEP_DELETE_CHECKPOINT("unlink", parent_fd, name.c_str());
    if (::unlinkat(parent_fd, name.c_str(), S_ISDIR(expected.st_mode) ? AT_REMOVEDIR : 0) != 0) {
        return result.system_error();
    }
    return true;
}

class Remover {
    // A directory being emptied. `pending` counts its own listing plus every
    // child directory not yet removed; the worker that drops it to zero removes
    // the directory itself and then reports to the owner.
    struct Directory {
        Link opened;
        std::shared_ptr<Directory> owner;
        int remaining;  // depth budget for children, as in remove_entry
        std::atomic<int> pending{1};
    };
    struct Task {
        std::shared_ptr<Directory> owner;  // the parent being emptied
        std::string name;
        struct stat expected;
    };

    const Root& root_;
    std::mutex mutex_;
    std::condition_variable wake_;
    std::vector<Task> tasks_;  // LIFO keeps the walk depth-first
    int active_ = 0;
    bool failed_ = false;
    std::string error_;
    std::atomic<std::uintmax_t> removed_{0};

    void fail(const Result& result) {
        std::lock_guard<std::mutex> lock(mutex_);
        if (!failed_) { failed_ = true; error_ = result.error; }
        wake_.notify_all();
    }
    bool stopped() {
        std::lock_guard<std::mutex> lock(mutex_);
        return failed_;
    }
    void push(Task task) {
        std::lock_guard<std::mutex> lock(mutex_);
        tasks_.push_back(std::move(task));
        wake_.notify_one();
    }

    // Called when a directory's listing ends or one of its children is gone.
    bool finish(std::shared_ptr<Directory> directory, Result& result) {
        while (directory && --directory->pending == 0) {
            if (stopped()) return true;  // another worker failed; change nothing more
            const Opened& self = *directory->opened;
            // `opened` keeps this inode pinned through the identity check.
            if (!unlink_checked(root_, self.parent.get(), self.name, self.identity, result)) return false;
            ++removed_;
            directory = directory->owner;
        }
        return true;
    }

    bool empty(const std::shared_ptr<Directory>& directory, Result& result) {
        const Opened& self = *directory->opened;
        Fd listing_fd(::openat(self.fd.get(), ".", O_RDONLY | O_DIRECTORY | O_CLOEXEC));
        if (listing_fd.get() < 0) return result.system_error();
        DIR* listing = ::fdopendir(listing_fd.get());
        if (!listing) return result.system_error();
        listing_fd.release();
        bool ok = true;
        while (ok && !stopped()) {
            errno = 0;
            struct dirent* entry = ::readdir(listing);
            if (!entry) {
                if (errno != 0) ok = result.system_error();
                break;
            }
            const std::string child = entry->d_name;
            if (child == "." || child == "..") continue;
            if (!unchanged(root_, &self, result)) { ok = false; break; }
            struct stat expected{};
            if (::fstatat(self.fd.get(), child.c_str(), &expected, AT_SYMLINK_NOFOLLOW) != 0) {
                ok = result.system_error();
                break;
            }
            if (S_ISDIR(expected.st_mode)) {
                if (directory->remaining <= 0) { ok = result.fail("Deletion depth limit reached"); break; }
                ++directory->pending;
                push({directory, child, expected});
            } else {
                // Symlinks inside a selected directory are unlinked, never opened.
                ok = unlink_checked(root_, &self, child, expected, result);
                if (ok) ++removed_;
            }
        }
        ::closedir(listing);
        if (!ok) return false;
        if (stopped()) return true;  // another worker failed; leave the rest
        return finish(directory, result);
    }

    bool run(Task task, Result& result) {
        auto opened = open_child(root_, task.owner->opened, task.name, task.expected, result);
        if (!opened) return false;
        auto directory = std::make_shared<Directory>();
        directory->opened = std::move(opened);
        directory->owner = task.owner;
        directory->remaining = task.owner->remaining - 1;
        return empty(directory, result);
    }

    void work() {
        for (;;) {
            Task task;
            {
                std::unique_lock<std::mutex> lock(mutex_);
                wake_.wait(lock, [&] { return failed_ || !tasks_.empty() || active_ == 0; });
                if (failed_ || tasks_.empty()) return;
                task = std::move(tasks_.back());
                tasks_.pop_back();
                ++active_;
            }
            Result result;
            if (!run(std::move(task), result)) fail(result);
            std::lock_guard<std::mutex> lock(mutex_);
            --active_;
            wake_.notify_all();
        }
    }

public:
    explicit Remover(const Root& root) : root_(root) {}

    // `target` is an opened, verified directory; `remaining` is the depth
    // budget remove_entry would pass to its children.
    Result remove(Link target, int remaining, int threads) {
        auto top = std::make_shared<Directory>();
        top->opened = std::move(target);
        top->remaining = remaining;
        Result result;
        {
            std::lock_guard<std::mutex> lock(mutex_);
            ++active_;  // the listing below counts as active work
        }
        std::vector<std::thread> workers;
        for (int i = 1; i < threads; ++i) workers.emplace_back([this] { work(); });
        if (!empty(top, result)) fail(result);
        {
            std::lock_guard<std::mutex> lock(mutex_);
            --active_;
            wake_.notify_all();
        }
        work();
        for (auto& worker : workers) worker.join();
        Result total;
        total.removed = removed_;
        total.error = error_;
        return total;
    }
};

} // namespace parallel

// threads > 1 empties a directory target with that many workers; files and
// threads == 1 use the serial walk.
inline Result remove(const Root& root, const std::string& target, int max_depth = 64,
                     int threads = 1) {
    Result result;
    if (root.fd.get() < 0) {
        result.fail("No scan performed yet; cannot validate delete target");
        return result;
    }
    std::string prefix = root.path;
    if (prefix.back() != '/') prefix += '/';
    if (target.compare(0, prefix.size(), prefix) != 0 || target.size() <= prefix.size()) {
        result.fail("Delete target must be strictly inside the scan root");
        return result;
    }
    std::vector<std::string> components;
    size_t start = prefix.size();
    while (start <= target.size()) {
        size_t end = target.find('/', start);
        if (end == std::string::npos) end = target.size();
        std::string component = target.substr(start, end - start);
        if (component.empty() || component == "." || component == ".." ||
            component.find('\0') != std::string::npos ||
            components.size() >= static_cast<size_t>(max_depth)) {
            result.fail("Invalid delete path component");
            return result;
        }
        components.push_back(std::move(component));
        if (end == target.size()) break;
        start = end + 1;
    }
    if (threads > 1) {
        parallel::Link parent;
        for (size_t i = 0; i + 1 < components.size(); ++i) {
            struct stat expected{};
            if (::fstatat(parallel::fd_of(root, parent.get()), components[i].c_str(), &expected,
                          AT_SYMLINK_NOFOLLOW) != 0) {
                result.system_error();
                return result;
            }
            if (!S_ISDIR(expected.st_mode)) {
                result.fail("Delete parent must be a directory, not a symlink");
                return result;
            }
            parent = parallel::open_child(root, parent, components[i], expected, result);
            if (!parent) return result;
        }
        if (!parallel::unchanged(root, parent.get(), result)) return result;
        struct stat expected{};
        if (::fstatat(parallel::fd_of(root, parent.get()), components.back().c_str(), &expected,
                      AT_SYMLINK_NOFOLLOW) != 0) {
            result.system_error();
            return result;
        }
        if (S_ISLNK(expected.st_mode)) {
            result.fail("Delete target is a symlink");
            return result;
        }
        if (S_ISDIR(expected.st_mode)) {
            if (max_depth <= 0) {
                result.fail("Deletion depth limit reached");
                return result;
            }
            auto target = parallel::open_child(root, parent, components.back(), expected, result);
            if (!target) return result;
            return parallel::Remover(root).remove(std::move(target), max_depth - 1, threads);
        }
        if (parallel::unlink_checked(root, parent.get(), components.back(), expected, result)) {
            ++result.removed;
        }
        return result;
    }
    Walk walk(root);
    for (size_t i = 0; i + 1 < components.size(); ++i) {
        struct stat expected{};
        if (::fstatat(walk.parent(), components[i].c_str(), &expected, AT_SYMLINK_NOFOLLOW) != 0) {
            result.system_error();
            return result;
        }
        if (!S_ISDIR(expected.st_mode)) {
            result.fail("Delete parent must be a directory, not a symlink");
            return result;
        }
        if (!walk.descend(components[i], expected, result)) return result;
    }
    remove_entry(walk, components.back(), max_depth, false, result);
    return result;
}

} // namespace safe_delete
