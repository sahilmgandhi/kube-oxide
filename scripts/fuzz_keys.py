#!/usr/bin/env python3
"""Fuzz the demo TUI with random key sequences in tmux; report crashes.

Exit code is non-zero when any seed crashes, so this can gate
automated checks. Usage: fuzz_keys.py [seeds]
"""
import atexit, os, random, shlex, shutil, subprocess, sys, time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
BIN = os.environ.get("K9S_OXIDE_BIN", os.path.join(ROOT, "target", "debug", "kube-oxide"))
KEYS = list("abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789:/?-_*[]<>.,") + \
       ["Enter", "Escape", "Space", "BSpace", "Up", "Down", "Left", "Right",
        "PgUp", "PgDn", "Tab", "Home", "End"]

def tmux(*a):
    return subprocess.run(["tmux", *a], capture_output=True, text=True)

def cleanup():
    tmux("kill-session", "-t", "ko-fuzz")

def main():
    if not os.path.isfile(BIN) or not os.access(BIN, os.X_OK):
        print(f"error: {BIN} not found/executable; run `cargo build` first "
              "(or set K9S_OXIDE_BIN)", file=sys.stderr)
        return 2
    if shutil.which("tmux") is None:
        print("error: tmux not found on PATH", file=sys.stderr)
        return 2
    try:
        seeds = int(sys.argv[1]) if len(sys.argv) > 1 else 12
    except ValueError:
        print("usage: fuzz_keys.py [seeds]", file=sys.stderr)
        return 2
    if seeds < 1:
        print("error: seeds must be positive", file=sys.stderr)
        return 2
    atexit.register(cleanup)
    crashes = []
    try:
        for seed in range(seeds):
            rng = random.Random(seed)
            cleanup()
            tmux("new-session", "-d", "-s", "ko-fuzz", "-x", "120", "-y", "35",
                 f"EDITOR=true {shlex.quote(BIN)} --demo -A --splashless; echo EXITED:$?; sleep 30")
            time.sleep(1.2)
            seq = []
            for i in range(120):
                k = rng.choice(KEYS); seq.append(k)
                if len(k) == 1:
                    tmux("send-keys", "-t", "ko-fuzz", "-l", k)
                else:
                    tmux("send-keys", "-t", "ko-fuzz", k)
                if i % 20 == 19:
                    time.sleep(0.3)
            time.sleep(0.8)
            out = tmux("capture-pane", "-t", "ko-fuzz", "-p").stdout
            if "EXITED:0" not in out and ("EXITED:" in out or "panic" in out):
                crashes.append((seed, seq, out[-1500:]))
                print("CRASH seed", seed, flush=True)
            else:
                print("ok seed", seed, flush=True)
            cleanup()
    except KeyboardInterrupt:
        print("interrupted", file=sys.stderr)
        return 130
    finally:
        cleanup()
    print("crashes:", len(crashes))
    for seed, seq, out in crashes:
        print(seed, seq); print(out)
    return 1 if crashes else 0

if __name__ == "__main__":
    sys.exit(main())
