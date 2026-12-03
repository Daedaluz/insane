#!/bin/sh
# Run inside a container with the AppImage at /app.AppImage (and xvfb, mesa, python3): checks no
# library is missing, the bundled SANE loads its genesys backend from where it is unpacked, and
# the window starts on a virtual display. FUSE is not needed (it unpacks).
set -u
cd /tmp && /app.AppImage --appimage-extract >/dev/null
r=/tmp/squashfs-root
s=$r/usr/lib/insane/sane
echo "== libraries"
for f in $r/usr/bin/insane $s/lib/libsane.so.1 $s/lib/sane/libsane-genesys.so.1; do
    ldd "$f" | grep "not found" && echo "MISSING in $f"
done
echo "== bundled SANE"
SANE_CONFIG_DIR=$s/etc/sane.d LD_LIBRARY_PATH=$s/lib/sane SANE_DEBUG_DLL=3 python3 - "$s" <<'PY' 2>&1 | grep -E "dlopen|rc=" | head -4
import ctypes, sys
l = ctypes.CDLL(sys.argv[1] + "/lib/libsane.so.1")
v = ctypes.c_int()
print("sane_init rc=", l.sane_init(ctypes.byref(v), None))
devs = ctypes.POINTER(ctypes.c_void_p)()
print("sane_get_devices rc=", l.sane_get_devices(ctypes.byref(devs), 0))
PY
echo "== window"
export HOME=/tmp/home; mkdir -p $HOME
xvfb-run -a -s "-screen 0 1280x800x24" timeout 12 /app.AppImage --appimage-extract-and-run --no-photocraft > /tmp/insane.log 2>&1
echo "exit $? (124 = still running after 12 s, as it should)"
grep -iE "error|panic|fail" /tmp/insane.log | head -5
