"""Measure a command with a monotonic clock and validate its exit status."""
import os
import subprocess
import sys
import time

label, *command = sys.argv[1:]
expected = int(os.environ.get("EXPECTED_EXIT", "0"))
start = time.monotonic_ns()
result = subprocess.run(command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
elapsed = (time.monotonic_ns() - start) / 1_000_000
if result.returncode != expected:
    print(f"{label} failed (exit {result.returncode}, expected {expected})", file=sys.stderr)
    sys.stderr.buffer.write(result.stdout[-2000:])
    sys.exit(1)
size = len(result.stdout)
print(f"{label:46} | {elapsed:8.2f} ms | {size:8} bytes | ~{(size + 3) // 4:7} tokens")
