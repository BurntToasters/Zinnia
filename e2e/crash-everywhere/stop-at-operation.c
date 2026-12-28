// Counts the file operations of the app at some paths and kills it before number N. For
// docs/validation/crash-everywhere.failure-modes.md.
// STOP_PATHS: how these paths begin, separated by ':'. STOP_AT: N, 0 only counts. STOP_LOG: list of
// operations.
#include <copyfile.h>
#include <errno.h>
#include <fcntl.h>
#include <mach-o/dyld.h>
#include <pthread.h>
#include <signal.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/attr.h>
#include <sys/clonefile.h>
#include <sys/param.h>
#include <sys/stat.h>
#include <sys/time.h>
#include <sys/uio.h>
#include <sys/xattr.h>
#include <unistd.h>

#define INTERPOSE(replacement, original)                                                  \
  __attribute__((used)) static struct {                                                   \
    const void *a;                                                                        \
    const void *b;                                                                        \
  } interpose_##original __attribute__((section("__DATA,__interpose"))) = {               \
      (const void *)(unsigned long)&replacement, (const void *)(unsigned long)&original}

int renameatx_np(int, const char *, int, const char *, unsigned int);
int renamex_np(const char *, const char *, unsigned int);

static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;
static char *starts[16];
static int start_count, stop_at, count, log_file = -1, active;

__attribute__((constructor)) static void start(void) {
  char program[MAXPATHLEN];
  uint32_t size = sizeof program;
  if (_NSGetExecutablePath(program, &size) != 0) return;
  size_t length = strlen(program);
  if (length < 7 || strcmp(program + length - 7, "/zinnia") != 0) return;
  const char *list = getenv("STOP_PATHS"), *at = getenv("STOP_AT"), *log = getenv("STOP_LOG");
  if (!list || !at || !log) return;
  char *copy = strdup(list);
  for (char *part = strtok(copy, ":"); part && start_count < 16; part = strtok(NULL, ":"))
    starts[start_count++] = part;
  stop_at = atoi(at);
  log_file = open(log, O_WRONLY | O_CREAT | O_APPEND | O_CLOEXEC, 0644);
  active = 1;
}

static int is_watched(const char *path) {
  for (int i = 0; i < start_count; i++)
    if (strncmp(path, starts[i], strlen(starts[i])) == 0) return 1;
  return 0;
}

static void full_path(int folder, const char *path, char *result) {
  result[0] = 0;
  if (!path) return;
  if (path[0] == '/') {
    strlcpy(result, path, MAXPATHLEN);
    return;
  }
  if (folder == AT_FDCWD) {
    if (!getcwd(result, MAXPATHLEN)) return;
  } else if (fcntl(folder, F_GETPATH, result) != 0) {
    result[0] = 0;
    return;
  }
  strlcat(result, "/", MAXPATHLEN);
  strlcat(result, path, MAXPATHLEN);
}

static void step(const char *what, const char *first, const char *second) {
  if (!active || (!is_watched(first) && !(second && is_watched(second)))) return;
  int saved = errno;
  pthread_mutex_lock(&lock);
  count++;
  char line[2 * MAXPATHLEN + 64];
  int length = snprintf(line, sizeof line, "%d\t%s\t%s\t%s\n", count, what, first, second ? second : "");
  if (log_file >= 0) write(log_file, line, (size_t)length);
  if (count == stop_at) {
    kill(getpid(), SIGKILL);
    for (;;) pause();
  }
  pthread_mutex_unlock(&lock);
  errno = saved;
}

static void step_file(const char *what, int file) {
  if (!active) return;
  char path[MAXPATHLEN];
  int saved = errno;
  int found = fcntl(file, F_GETPATH, path) == 0;
  errno = saved;
  if (found) step(what, path, NULL);
}

static void step_at(const char *what, int folder, const char *path, int folder2, const char *path2) {
  if (!active) return;
  char first[MAXPATHLEN], second[MAXPATHLEN];
  full_path(folder, path, first);
  if (path2) full_path(folder2, path2, second);
  step(what, first, path2 ? second : NULL);
}

static int my_open(const char *path, int flags, ...) {
  int mode = 0;
  if (flags & O_CREAT) {
    va_list arguments;
    va_start(arguments, flags);
    mode = va_arg(arguments, int);
    va_end(arguments);
  }
  if (flags & (O_CREAT | O_TRUNC)) step_at("open", AT_FDCWD, path, 0, NULL);
  return open(path, flags, mode);
}
INTERPOSE(my_open, open);

static int my_openat(int folder, const char *path, int flags, ...) {
  int mode = 0;
  if (flags & O_CREAT) {
    va_list arguments;
    va_start(arguments, flags);
    mode = va_arg(arguments, int);
    va_end(arguments);
  }
  if (flags & (O_CREAT | O_TRUNC)) step_at("openat", folder, path, 0, NULL);
  return openat(folder, path, flags, mode);
}
INTERPOSE(my_openat, openat);

static int my_fcntl(int file, int command, ...) {
  va_list arguments;
  va_start(arguments, command);
  void *argument = va_arg(arguments, void *);
  va_end(arguments);
  if (command == F_FULLFSYNC || command == F_BARRIERFSYNC || command == F_PREALLOCATE) step_file("sync", file);
  return fcntl(file, command, argument);
}
INTERPOSE(my_fcntl, fcntl);

#define PATH1(name, type, args, call, folder, path)                                       \
  static type my_##name args {                                                            \
    step_at(#name, folder, path, 0, NULL);                                                \
    return name call;                                                                     \
  }                                                                                       \
  INTERPOSE(my_##name, name)
#define PATH2(name, args, call, folder, path, folder2, path2)                             \
  static int my_##name args {                                                             \
    step_at(#name, folder, path, folder2, path2);                                         \
    return name call;                                                                     \
  }                                                                                       \
  INTERPOSE(my_##name, name)
#define FILE1(name, type, args, call, file)                                               \
  static type my_##name args {                                                            \
    step_file(#name, file);                                                               \
    return name call;                                                                     \
  }                                                                                       \
  INTERPOSE(my_##name, name)

PATH1(unlink, int, (const char *path), (path), AT_FDCWD, path);
PATH1(rmdir, int, (const char *path), (path), AT_FDCWD, path);
PATH1(mkdir, int, (const char *path, mode_t mode), (path, mode), AT_FDCWD, path);
PATH1(chmod, int, (const char *path, mode_t mode), (path, mode), AT_FDCWD, path);
PATH1(unlinkat, int, (int folder, const char *path, int flags), (folder, path, flags), folder, path);
PATH1(mkdirat, int, (int folder, const char *path, mode_t mode), (folder, path, mode), folder, path);
PATH1(fchmodat, int, (int folder, const char *path, mode_t mode, int flags), (folder, path, mode, flags), folder, path);
PATH1(setxattr, int, (const char *path, const char *name, const void *value, size_t size, uint32_t position, int options), (path, name, value, size, position, options), AT_FDCWD, path);
PATH1(removexattr, int, (const char *path, const char *name, int options), (path, name, options), AT_FDCWD, path);
PATH1(symlinkat, int, (const char *target, int folder, const char *path), (target, folder, path), folder, path);
PATH1(symlink, int, (const char *target, const char *path), (target, path), AT_FDCWD, path);
PATH1(utimensat, int, (int folder, const char *path, const struct timespec times[2], int flags), (folder, path, times, flags), folder, path);
PATH1(setattrlist, int, (const char *path, void *list, void *buffer, size_t size, uint32_t options), (path, list, buffer, size, options), AT_FDCWD, path);

PATH2(rename, (const char *from, const char *to), (from, to), AT_FDCWD, from, AT_FDCWD, to);
PATH2(renameat, (int from_folder, const char *from, int to_folder, const char *to), (from_folder, from, to_folder, to), from_folder, from, to_folder, to);
PATH2(renamex_np, (const char *from, const char *to, unsigned int flags), (from, to, flags), AT_FDCWD, from, AT_FDCWD, to);
PATH2(renameatx_np, (int from_folder, const char *from, int to_folder, const char *to, unsigned int flags), (from_folder, from, to_folder, to, flags), from_folder, from, to_folder, to);
PATH2(link, (const char *from, const char *to), (from, to), AT_FDCWD, from, AT_FDCWD, to);
PATH2(linkat, (int from_folder, const char *from, int to_folder, const char *to, int flags), (from_folder, from, to_folder, to, flags), from_folder, from, to_folder, to);
PATH2(clonefile, (const char *from, const char *to, uint32_t flags), (from, to, flags), AT_FDCWD, from, AT_FDCWD, to);
PATH2(clonefileat, (int from_folder, const char *from, int to_folder, const char *to, uint32_t flags), (from_folder, from, to_folder, to, flags), from_folder, from, to_folder, to);
PATH2(copyfile, (const char *from, const char *to, copyfile_state_t state, copyfile_flags_t flags), (from, to, state, flags), AT_FDCWD, from, AT_FDCWD, to);

static int my_fclonefileat(int file, int folder, const char *to, uint32_t flags) {
  step_at("fclonefileat", folder, to, 0, NULL);
  return fclonefileat(file, folder, to, flags);
}
INTERPOSE(my_fclonefileat, fclonefileat);

FILE1(write, ssize_t, (int file, const void *data, size_t size), (file, data, size), file);
FILE1(pwrite, ssize_t, (int file, const void *data, size_t size, off_t offset), (file, data, size, offset), file);
FILE1(writev, ssize_t, (int file, const struct iovec *data, int size), (file, data, size), file);
FILE1(ftruncate, int, (int file, off_t size), (file, size), file);
FILE1(fsync, int, (int file), (file), file);
FILE1(fchmod, int, (int file, mode_t mode), (file, mode), file);
FILE1(futimens, int, (int file, const struct timespec times[2]), (file, times), file);
FILE1(fsetattrlist, int, (int file, void *list, void *buffer, size_t size, uint32_t options), (file, list, buffer, size, options), file);
FILE1(fsetxattr, int, (int file, const char *name, const void *value, size_t size, uint32_t position, int options), (file, name, value, size, position, options), file);

static int my_fcopyfile(int from, int to, copyfile_state_t state, copyfile_flags_t flags) {
  step_file("fcopyfile", to);
  return fcopyfile(from, to, state, flags);
}
INTERPOSE(my_fcopyfile, fcopyfile);
