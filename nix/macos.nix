{
  lib,
  stdenv,
  callPackage,
  swift,
  rcodesign,
}:
let
  version = (lib.importTOML ../Cargo.toml).workspace.package.version;

  rinze-client = callPackage ./rinze-client.nix { };
  header = "${rinze-client}/include/rinze_client.h";
  # 指定しないと swiftc はビルドした機械の macOS の版を下限にする。Info.plist の LSMinimumSystemVersion に合わせる
  target = "${stdenv.hostPlatform.darwinArch}-apple-macosx14.0";
in
stdenv.mkDerivation {
  pname = "rinze-macos";
  inherit version;
  src = ../macos;

  nativeBuildInputs = [ swift ];

  buildPhase = ''
    runHook preBuild
    swiftc -O -swift-version 5 -target ${target} -import-objc-header ${header} \
      -framework Cocoa -framework InputMethodKit \
      -o rinze Sources/*.swift ${rinze-client}/lib/librinze_client.a
    runHook postBuild
  '';

  doCheck = true;
  checkPhase = ''
    runHook preCheck
    swiftc -swift-version 5 -target ${target} -import-objc-header ${header} \
      -o test Sources/Keys.swift Sources/Modes.swift Sources/DirectApps.swift Tests/main.swift
    ./test Info.plist Resources rinze.entitlements
    swiftc -swift-version 5 -target ${target} -o session-test Sources/InputSession.swift Tests/InputSessionTests.swift
    ./session-test
    runHook postCheck
  '';

  installPhase = ''
    runHook preInstall
    app="$out/Library/Input Methods/rinze.app/Contents"
    mkdir -p "$app/MacOS" "$app/Resources"
    cp rinze "$app/MacOS/rinze"
    cp -R Resources/. "$app/Resources/"
    sed -e '/<key>CFBundleShortVersionString<\/key>/{n;s|<string>.*</string>|<string>${version}</string>|;}' \
      Info.plist > "$app/Info.plist"
    runHook postInstall
  '';

  # strip などによる実行ファイルの変更が終わってから署名する。
  postFixup = ''
    ${rcodesign}/bin/rcodesign sign --entitlements-xml-file ${../macos/rinze.entitlements} \
      "$out/Library/Input Methods/rinze.app"
  '';

  passthru = { inherit rinze-client; };

  meta = {
    description = "rinze の macOS 向けの入力メソッド";
    platforms = lib.platforms.darwin;
  };
}
