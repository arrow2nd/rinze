"""Darwin の完成品を検査する。通信試験は専用アカウントでのみ明示的に実行する。"""

import os
from pathlib import Path
import plistlib
import pwd
import shutil
import socket
import subprocess
import sys
from contextlib import ExitStack, contextmanager

MACOS = Path(__file__).resolve().parents[1]
ENTITLEMENTS = MACOS / "rinze.entitlements"


def verify(app):
    subprocess.run(["/usr/bin/codesign", "--verify", "--strict", app], check=True)
    embedded = subprocess.check_output(
        ["/usr/bin/codesign", "-d", "--entitlements", "-", "--xml", app]
    )
    actual = plistlib.loads(embedded)
    expected = plistlib.loads(ENTITLEMENTS.read_bytes())
    if actual != expected or actual.get("com.apple.security.app-sandbox") is not True:
        raise SystemExit(f"{app} の署名の権限が一致しない")
    print(f"署名と権限を確認した: {app}")


def build_probe(stage):
    # 入力メソッドの登録情報や UserDefaults を共有しない。
    app = stage / "Probe.app"
    binary = app / "Contents/MacOS/Probe"
    binary.parent.mkdir(parents=True)
    (app / "Contents/Info.plist").write_bytes(
        plistlib.dumps(
            {
                "CFBundleIdentifier": "io.github.arrow2nd.rinze.sandbox-test",
                "CFBundleExecutable": binary.name,
                "CFBundlePackageType": "APPL",
                "CFBundleVersion": "1",
            }
        )
    )
    subprocess.run(
        [
            "/usr/bin/xcrun",
            "clang",
            "-Wall",
            "-Wextra",
            "-Werror",
            MACOS / "Tests/sandbox.c",
            "-o",
            binary,
        ],
        check=True,
    )
    subprocess.run(["sh", MACOS / "sign.sh", app, ENTITLEMENTS], check=True)
    verify(app)
    return binary


@contextmanager
def fresh_directory(path):
    # mkdir が失敗した場合、既存のディレクトリやリンクには一切触れない。
    path.mkdir(mode=0o700)
    identity = path.lstat()
    try:
        yield path
    finally:
        if os.path.samestat(identity, path.lstat()):
            subprocess.run(["trash", path], check=True)


def listen(stack, family, address):
    server = stack.enter_context(socket.socket(family))
    server.settimeout(3)
    server.bind(address)
    server.listen()
    # 拒否と待ち受け不良を区別するため、保護範囲外からも接続して確認する。
    with socket.socket(family) as client:
        client.settimeout(3)
        client.connect(server.getsockname())
        server.accept()[0].close()
    return server


def probe(binary, directory):
    with ExitStack() as stack:
        default = listen(stack, socket.AF_UNIX, str(directory / "rinze.sock"))
        neighbor = listen(stack, socket.AF_UNIX, str(directory / "neighbor.sock"))
        tcp = listen(stack, socket.AF_INET, ("127.0.0.1", 0))
        subprocess.run([binary, str(tcp.getsockname()[1])], check=True, timeout=15)
        default.accept()[0].close()
        for server in (neighbor, tcp):
            server.setblocking(False)
            try:
                server.accept()[0].close()
            except BlockingIOError:
                continue
            raise SystemExit("許可を想定しない接続を受け付けた")
    print("既定ソケットへの接続と、隣接ソケット・ループバック TCP の拒否を確認した")


def isolated_test():
    user = pwd.getpwuid(os.getuid())
    home = Path(user.pw_dir)
    if (
        user.pw_name != "rinze-sandbox-test"
        or os.getuid() != os.geteuid()
        or os.getuid() == 0
        or os.environ.get("HOME") != str(home)
    ):
        raise SystemExit("専用の非管理者アカウント rinze-sandbox-test で実行する")
    cache = home / "Library/Caches"
    if cache.resolve(strict=True) != cache or cache.stat().st_uid != user.pw_uid:
        raise SystemExit("専用アカウントのキャッシュを確認できない")
    if not shutil.which("trash"):
        raise SystemExit("trash が必要である")
    with fresh_directory(cache / "rinze") as directory:
        probe(build_probe(directory), directory)


if __name__ == "__main__":
    if sys.platform != "darwin":
        raise SystemExit("macOS が必要である")
    if len(sys.argv) == 3 and sys.argv[1] == "--verify":
        store = Path(sys.argv[2]).resolve(strict=True)
        if store.parent != Path("/nix/store"):
            raise SystemExit("Nix ストアの出力を指定する")
        verify(MACOS / "build/rinze.app")
        verify(store / "Library/Input Methods/rinze.app")
    elif sys.argv[1:] == ["--isolated-network-test"]:
        isolated_test()
    else:
        raise SystemExit(
            "引数は --verify <Nix 出力> または --isolated-network-test を指定する"
        )
