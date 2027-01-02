# Sourced by the two isolated short test runners. No fixture or responder.
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
args=(--offline --builders '' --max-jobs 0 --option substitute false --impure -f ../ramdisk.nix)
timeout 40 nix build --dry-run --no-link "${args[@]}" 2>&1 | tee "$work/plan"
if grep -E '\.drv$|will be fetched|will be built' "$work/plan"; then exit 2; fi
paths=$(timeout 35 nix eval --raw "${args[@]}" --apply 'xs: builtins.concatStringsSep " " (map (x: x.outPath) xs)')
echo "$paths"
read -r kernel modules qemu busybox xz cpio python libc <<< "$paths"
for path in $paths; do test -d "$path"; done
[[ $kernel == /nix/store/wad13pnpsva4i1y5ibqiprkl04jkv8ag-linux-6.18.53 ]]
[[ $modules == /nix/store/lpknlagx97fbnrvbxmp12qzazg2sa9ar-linux-6.18.53-modules ]]
if [[ ${1:-} == --plan && $# == 1 ]]; then exit 0; fi
[[ $# == 0 ]]
export PATH="$python/bin:$xz/bin:$cpio/bin:$PATH" PYTHONDONTWRITEBYTECODE=1
unset PYTHONPATH PYTHONHOME
root=$work/root
mkdir -p "$root"/{bin,proc,sys,dev,run,etc,tmp}
cp "$busybox/bin/busybox" "$root/bin/"
for cmd in sh mount grep cat insmod dmesg tail poweroff "${extra_commands[@]}"; do ln -s busybox "$root/bin/$cmd"; done
stdlib=$(python3 -c 'import sysconfig; print(sysconfig.get_path("stdlib"))')
mkdir -p "$root$stdlib"
(cd "$stdlib" && tar --mode=u+rwX --exclude=__pycache__ --exclude=site-packages --exclude=test -cf - .) | tar -C "$root$stdlib" -xf -
loader=$libc/lib/ld-linux-x86-64.so.2
install -D "$loader" "$root$loader"
for binary in "$python/bin/python3" "$stdlib"/lib-dynload/_ctypes.*.so; do
    install -D "$binary" "$root$binary"
    "$loader" --list "$binary" > "$work/libs"
    while read -r soname arrow path rest; do
        if [[ $arrow == '=>' ]]; then install -D "$path" "$root$path"; fi
    done < "$work/libs"
done
ln -s "$python/bin/python3" "$root/bin/python3"

boot_guest() {
    (cd "$root" && find . -print0 | cpio -o --null -H newc --owner=0:0) > "$work/initrd"
    timeout 105 "$qemu/bin/qemu-system-x86_64" -accel tcg -cpu max -m 512 -nodefaults \
        -no-user-config -display none -serial stdio -monitor none -nic none -no-reboot \
        -kernel "$kernel/bzImage" -initrd "$work/initrd" \
        -append "console=ttyS0 panic=1 quiet $1" | tee "$work/log"
    grep -q '^TRIAL-DONE' "$work/log"
    if grep -Ei 'USB-GUEST-FAILED|BUG:|Oops:|WARNING: CPU:|Call Trace:|Kernel panic' "$work/log"; then exit 1; fi
}
