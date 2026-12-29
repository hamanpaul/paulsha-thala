// 從 fork 前到 wait4 後計時。只記錄待測程式的 CPU 和 RSS，排除外層工具。
#define _GNU_SOURCE
#include <errno.h>
#include <stdio.h>
#include <sys/resource.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

int main(int argc, char **argv) {
    struct timespec start, end;
    struct rusage usage;
    int status;
    if (argc < 2 || clock_gettime(CLOCK_MONOTONIC, &start))
        return 125;
    pid_t child = fork();
    if (child < 0)
        return 125;
    if (!child) {
        execv(argv[1], argv + 1);
        _exit(127);
    }
    while (wait4(child, &status, 0, &usage) < 0) {
        if (errno != EINTR)
            return 125;
    }
    if (clock_gettime(CLOCK_MONOTONIC, &end) || !WIFEXITED(status))
        return 125;
    FILE *out = fopen("clock.json", "wx");
    if (!out)
        return 125;
    long long ns = (end.tv_sec - start.tv_sec) * 1000000000LL + end.tv_nsec - start.tv_nsec;
    int written = fprintf(out,
        "{\"ns\":%lld,\"peak_rss_kib\":%ld,\"user_s\":%ld.%06ld,\"system_s\":%ld.%06ld}\n",
        ns, usage.ru_maxrss,
        usage.ru_utime.tv_sec, usage.ru_utime.tv_usec,
        usage.ru_stime.tv_sec, usage.ru_stime.tv_usec);
    if (fclose(out) || written < 0)
        return 125;
    return WEXITSTATUS(status);
}
