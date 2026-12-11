# Instructions and cycles of several builds on several scripts, as the
# kernel counts them for each process (proc_pid_rusage, which
# `/usr/bin/time -l` prints too):
#   counters.py label=binary ... -- script.lua ...
# Each is run REPS times (5). The count includes the kernel's work for the
# process, which only ever adds: the first run of a new build pays about
# half a percent to read its pages, and now and then a run pays for
# something else. So the table gives the fewest instructions any run took,
# which repeats to a hundredth of a percent, with the median of the cycles,
# which vary with whatever else the machine runs, and the ratio of each
# build's instructions to the first's. A script that grows large arrays
# still varies by up to 1% (`tables`): whether macOS can grow a block where
# it lies, or must copy it, depends on where it placed memory in that run.
# The string hash seeds are pinned, as by scripts/count.sh on Linux, by a
# library loaded first: moonlet's seed (Rust's standard library asks
# CCRandomGenerateBytes) is then the same in each run, and so are the keys
# that collide. C Lua's mixes the time (pinned too) with addresses macOS
# randomises, so C Lua's counts stay a little noisy.
# A helper of our own starts each run and reads its counters after it ends,
# before reaping it: /usr/bin/time cannot be used, because macOS drops the
# DYLD_ variables of its own programs, and so of their children, and the
# seeds would not be pinned.
import os, shutil, statistics, subprocess, sys, tempfile

PIN = r"""
#include <CommonCrypto/CommonRandom.h>
#include <string.h>
#include <time.h>
static CCRNGStatus pin_random(void *bytes, size_t count) { memset(bytes, 0x5a, count); return kCCSuccess; }
static time_t pin_time(time_t *t) { if (t) *t = 1; return 1; }
__attribute__((used)) static struct { const void *with, *instead; } interpose[]
    __attribute__((section("__DATA,__interpose"))) = {
    { (const void *)pin_random, (const void *)CCRandomGenerateBytes },
    { (const void *)pin_time, (const void *)time },
};
"""
RUN = r"""
#include <fcntl.h>
#include <libproc.h>
#include <spawn.h>
#include <stdio.h>
#include <sys/resource.h>
#include <sys/wait.h>
extern char **environ;
int main(int argc, char **argv) {
    if (argc < 2) return 2;
    posix_spawn_file_actions_t out;
    posix_spawn_file_actions_init(&out);
    posix_spawn_file_actions_addopen(&out, 1, "/dev/null", O_WRONLY, 0);
    pid_t pid;
    if (posix_spawn(&pid, argv[1], &out, NULL, argv + 1, environ) != 0) return 2;
    siginfo_t info;
    struct rusage_info_v4 ru;
    if (waitid(P_PID, pid, &info, WEXITED | WNOWAIT) != 0
        || proc_pid_rusage(pid, RUSAGE_INFO_V4, (rusage_info_t *)&ru) != 0) return 2;
    int status;
    waitpid(pid, &status, 0);
    if (!WIFEXITED(status) || WEXITSTATUS(status) != 0) return 1;
    printf("%llu %llu\n", ru.ri_instructions, ru.ri_cycles);
    return 0;
}
"""
REPS = int(os.environ.get("REPS", "5"))

tools = tempfile.mkdtemp()
pin, run = os.path.join(tools, "pin.dylib"), os.path.join(tools, "run")
# python3 started by its macOS shim names an SDK of its own (SDKROOT).
cc = {k: v for k, v in os.environ.items() if k != "SDKROOT"}
subprocess.run(["xcrun", "clang", "-dynamiclib", "-O2", "-o", pin, "-x", "c", "-"],
               input=PIN, text=True, env=cc, check=True)
subprocess.run(["xcrun", "clang", "-O2", "-o", run, "-x", "c", "-"],
               input=RUN, text=True, env=cc, check=True)
env = dict(os.environ, DYLD_INSERT_LIBRARIES=pin)

args = sys.argv[1:]
sep = args.index("--")
engines = [a.split("=", 1) for a in args[:sep]]
scripts = args[sep + 1:]

def measure(binary, script):
    r = subprocess.run([run, binary, script], env=env, capture_output=True, text=True)
    if r.returncode != 0:
        sys.exit(f"{binary} {script} failed: {r.stderr.strip()}")
    instructions, cycles = map(int, r.stdout.split())
    return instructions, cycles

print(f"{'M':<10}" + "".join(f"{label + ': instr  cycles':>32}" for label, _ in engines))
for script in scripts:
    cells, base = [], None
    for _, binary in engines:
        runs = [measure(binary, script) for _ in range(REPS)]
        instr = min(i for i, _ in runs)
        cycles = statistics.median(c for _, c in runs)
        base = base or instr
        cells.append(f"{instr / 1e6:9.1f} {cycles / 1e6:8.1f} {instr / base:5.3f}")
    print(f"{os.path.basename(script)[:-4]:<10}" + "".join(f"{c:>32}" for c in cells))
shutil.rmtree(tools)
