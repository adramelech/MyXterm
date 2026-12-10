# Project-specific working rules

- Before rebuilding the Windows desktop executable, check whether a process is running from the exact output path being rebuilt (normally `target/fast/myxterm.exe`). If it is, stop that process so the build can replace the executable. Do not stop a process running from any other path.
