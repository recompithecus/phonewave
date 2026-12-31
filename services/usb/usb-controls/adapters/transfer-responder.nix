# Native builds can exercise the real daemon over upstream's socket endpoints.
# Neither the shim nor the example config (which exports /) is installed.
{
  stdenv,
  fetchFromGitHub,
  python3,
  withTests ? false,
}:
stdenv.mkDerivation {
  pname = "umtprd";
  version = "unstable-c79faa2";
  src = fetchFromGitHub {
    owner = "viveris";
    repo = "uMTP-Responder";
    rev = "c79faa212108cce4909ab28dfafe6abca82d2d1c";
    hash = "sha256-fNDHo+UDG3DzZe+CeYZYxZun4L+O5T7+Rv7/ImRpT8U=";
  };
  # Only this trial package changes policy. Replace both upstream upload handlers.
  patches = [ ./transfer-trial.patch ./transfer-completion.patch ];
  postPatch = ''
    rm src/mtp_operations/mtp_op_sendobjectinfo.c
    cp ${./transfer-upload.c} src/mtp_operations/mtp_op_sendobject.c
  '';
  makeFlags = [ "CC=${stdenv.cc.targetPrefix}cc" ];
  doCheck = withTests && stdenv.buildPlatform == stdenv.hostPlatform;
  nativeCheckInputs = [ python3 ];
  checkPhase = if !withTests then null else ''
    runHook preCheck
    # Test only: make RLIMIT_FSIZE return EFBIG instead of killing the child.
    cat >> tests/fake_ffs.c <<'EOF'
    #include <signal.h>
    __attribute__((constructor)) static void ignore_file_limit_signal(void) { signal(SIGXFSZ, SIG_IGN); }
    EOF
    echo "#include <errno.h>" > tests/shim.h
    sed -i '/^#define _GNU_SOURCE/a#include "shim.h"' tests/fake_ffs.c
    sed -i -e "/static volatile int ep0_fd/a static int test_in = -1, test_out = -1; static void before_read(int); static int fail_source(int);" \
      -e "/ep0_fd = fd;/a\\    if (strstr(path, \"/ep1\")) test_in = fd; else if (strstr(path, \"/ep2\")) test_out = fd;" \
      -e "/return real_read(fd/i\\    if (fail_source(fd)) { errno = EIO; return -1; } before_read(fd);" tests/fake_ffs.c
    cat ${../tests/transfer-faults.c} >> tests/fake_ffs.c
    # A separate test binary pins the race between observing an active
    # transfer and posting cancellation. Never install the instrumented copy.
    cp umtprd original
    sed -i '/if (mtp_context->transferring_file_data) {/a\    extern void drain_barrier(void); drain_barrier();' src/usb_gadget.c
    cp ${../tests/transfer-barrier.c} src/drain_barrier.c
    make "''${makeFlagsArray[@]}" umtprd obj/fake_ffs.so
    mv umtprd drain-probe
    mv original umtprd
    cp -r ${../.} controls
    chmod -R u+w controls
    patchShebangs --build controls/validate-fixture controls/adapters/transfer
    stat -f -c "Native fixture: %T %a free blocks %d free inodes of %c" "$TMPDIR"
    PYTHONPATH="$PWD/tests" python3 -B controls/tests/transfer-responder.py
    runHook postCheck
  '';
  installPhase = ''
    runHook preInstall
    install -Dm755 umtprd "$out/bin/umtprd"
    runHook postInstall
  '';
}
