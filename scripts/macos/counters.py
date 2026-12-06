# Cycles and instructions of several builds on several scripts, read from
# the CPU's own counters by Xcode's Instruments:
#   counters.py <template> label=binary ... -- script.lua ...
# Each is run REPS times (5). Instruments sometimes loses samples, a stretch
# of cycles and of instructions together, which only ever lowers the totals:
# the instructions are the most any run counted, and the cycles those
# instructions times the median of the runs' cycles per instruction, which a
# lost stretch hardly changes. Scripts should run for a third of a second at
# least. A recording or export that takes over two minutes is a lost run too.
# Instruments starts the program on its own, not under the terminal, so macOS
# asks the program itself before it reads files on an external disk, and asks
# again for every new build: a dialog nobody answers stalls the run until it
# is lost. Each run therefore reads a copy of the script, in its own
# directory on the startup disk.
# The string hash seeds are pinned, as by scripts/count.sh on Linux, by a
# library loaded first: moonlet's seed (Rust's standard library asks
# CCRandomGenerateBytes) is then the same in each run, and so are the keys
# that collide. C Lua's mixes the time (pinned too) with addresses macOS
# randomises, so C Lua's counts stay a little noisy.
import shutil, subprocess, sys, os, re, tempfile, xml.etree.ElementTree as ET
env = dict(os.environ, DEVELOPER_DIR="/Applications/Xcode.app/Contents/Developer")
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
pin_dir = tempfile.mkdtemp()
pin = os.path.join(pin_dir, "pin.dylib")
# Xcode's own SDK: python3 started by its macOS shim names another (SDKROOT).
subprocess.run(["xcrun", "clang", "-dynamiclib", "-O2", "-o", pin, "-x", "c", "-"], input=PIN, text=True,
               env={k: v for k, v in env.items() if k != "SDKROOT"}, check=True)
args = sys.argv[1:]
template = args[0]
sep = args.index("--")
engines = [a.split("=", 1) for a in args[1:sep]]
scripts = args[sep + 1:]
LIMIT = 120
def run(binary, script):
    # A run Instruments fails is tried again, twice.
    for _ in range(3):
        d = tempfile.mkdtemp()
        try:
            copy = shutil.copy(script, d)
            return record(binary, copy, os.path.join(d, "r.trace"), d)
        except (subprocess.TimeoutExpired, subprocess.CalledProcessError, ET.ParseError, TypeError) as e:
            why = (getattr(e, "stderr", None) or str(e)).strip().splitlines()[-1:]
            print(f"  (lost: {binary} {os.path.basename(script)}: {type(e).__name__} {why})", file=sys.stderr)
        finally:
            subprocess.run(["rm", "-rf", d])
    return (0, 0)
def record(binary, script, t, d):
    subprocess.run(["xcrun", "xctrace", "record", "--quiet", "--template", template, "--output", t,
                    "--target-stdout", "/dev/null", "--env", f"DYLD_INSERT_LIBRARIES={pin}",
                    "--launch", "--", binary, script], env=env,
                   cwd=d, check=True, capture_output=True, timeout=LIMIT)
    xml = subprocess.run(["xcrun", "xctrace", "export", "--input", t, "--xpath",
                          '/trace-toc/run[@number="1"]/data/table[@schema="counters-profile"]'],
                         env=env, capture_output=True, text=True, timeout=LIMIT, check=True).stdout
    byid, total = {}, None
    for row in ET.fromstring(xml).iter("row"):
        pe = row.find("pmc-events")
        if pe is None:
            continue
        vals = byid[pe.get("ref")] if pe.get("ref") else [int(x) for x in (pe.text or "").split()]
        if not pe.get("ref"):
            byid[pe.get("id")] = vals
        total = vals if total is None else [a + b for a, b in zip(total, vals)]
    return total[0], total[1]
print(f"{'cycles (instructions), M':<14}" + "".join(f"{l:>24}" for l, _ in engines))
for script in scripts:
    reps = int(os.environ.get("REPS", "5"))
    res = []
    for _, b in engines:
        runs = [r for r in (run(b, script) for _ in range(reps)) if r[1] > 0]
        if not runs:
            res.append((0, 0))
            continue
        most = max(i for _, i in runs)
        cpi = sorted(c / i for c, i in runs)[len(runs) // 2]
        res.append((cpi * most, most))
    base = res[0][0]
    cells = []
    for c, i in res:
        ratio = c / base if base else 0
        cells.append(f"{c/1e6:8.1f} ({i/1e6:7.0f}) {ratio:5.2f}")
    print(f"{os.path.basename(script)[:-4]:<14}" + "".join(f"{x:>24}" for x in cells))
shutil.rmtree(pin_dir)
