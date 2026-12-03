#!/bin/sh
# Run inside a container where the package is installed (with xvfb, mesa and python3): checks
# no library is missing, the built-in SANE loads its genesys backend, and the window starts on a
# virtual display.
set -u
echo "== libraries"
for f in /usr/bin/insane /usr/lib/insane/sane/lib/libsane.so.1 /usr/lib/insane/sane/lib/sane/libsane-genesys.so.1; do
    ldd "$f" | grep "not found" && echo "MISSING in $f"
done
echo "== built-in SANE"
SANE_DEBUG_DLL=4 python3 - <<'PY' 2>&1 | grep -E "init: backend|loading|sane_init|rc=" | head -8
import ctypes
l = ctypes.CDLL("/usr/lib/insane/sane/lib/libsane.so.1")
v = ctypes.c_int()
print("sane_init rc=", l.sane_init(ctypes.byref(v), None))
devs = ctypes.POINTER(ctypes.c_void_p)()
print("sane_get_devices rc=", l.sane_get_devices(ctypes.byref(devs), 0))
PY
echo "== window"
export HOME=/tmp/home; mkdir -p $HOME
xvfb-run -a -s "-screen 0 1280x800x24" timeout 12 insane --no-photocraft > /tmp/insane.log 2>&1
echo "exit $? (124 = still running after 12 s, as it should)"
grep -iE "error|panic|fail" /tmp/insane.log | head -5
