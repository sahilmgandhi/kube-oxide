#!/usr/bin/env python3
"""Fuzz the demo TUI with random key sequences in tmux; report crashes."""
import random, subprocess, sys, time
KEYS = list("abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789:/?-_*[]<>.,") + \
       ["Enter","Escape","Space","BSpace","Up","Down","Left","Right","PgUp","PgDn","Tab","Home","End"]
def tmux(*a): return subprocess.run(["tmux",*a],capture_output=True,text=True)
seeds = int(sys.argv[1]) if len(sys.argv)>1 else 12
crashes=[]
for seed in range(seeds):
    rng=random.Random(seed)
    tmux("kill-session","-t","ko-fuzz")
    tmux("new-session","-d","-s","ko-fuzz","-x","120","-y","35",
         "EDITOR=true ./target/debug/kube-oxide --demo -A --splashless; echo EXITED:$?; sleep 30")
    time.sleep(1.2)
    seq=[]
    for i in range(120):
        k=rng.choice(KEYS); seq.append(k)
        if len(k)==1: tmux("send-keys","-t","ko-fuzz","-l",k)
        else: tmux("send-keys","-t","ko-fuzz",k)
        if i%20==19: time.sleep(0.3)
    time.sleep(0.8)
    out=tmux("capture-pane","-t","ko-fuzz","-p").stdout
    if "EXITED" in out or "panic" in out:
        crashes.append((seed,seq,out[-1500:]))
        print("CRASH seed",seed, flush=True)
    else:
        print("ok seed",seed, flush=True)
    tmux("kill-session","-t","ko-fuzz")
print("crashes:",len(crashes))
for seed,seq,out in crashes:
    print(seed,seq); print(out)
