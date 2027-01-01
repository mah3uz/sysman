{
  lib,
  rustPlatform,
  pkg-config,
  clang,
  rustfmt,
  librsvg,
  patchelf,
  addDriverRunpath,
  libbpf,
  elfutils,
  zlib,
  zstd,
  fontconfig,
  freetype,
  libxkbcommon,
  libxcb,
  libx11,
  wayland,
  libglvnd,
  vulkan-loader,
  libdrm,
}:
let
  root = ../..;
in
rustPlatform.buildRustPackage {
  pname = "sysman";
  version = (lib.importTOML (root + "/Cargo.toml")).workspace.package.version;

  src = lib.fileset.toSource {
    inherit root;
    fileset = lib.fileset.unions (map (f: root + "/${f}") [
      "Cargo.toml"
      "Cargo.lock"
      "crates"
      "assets"
      "dist"
      "LICENSE"
      "README.md"
    ]);
  };

  cargoLock = {
    lockFile = root + "/Cargo.lock";
    outputHashes."appmarks-0.1.0" = "sha256-o2wxmpIBi6P4hZdH4awJRNHNFhgXYYyw8+Jwoa591Ds=";
  };

  nativeBuildInputs = [ pkg-config clang rustfmt librsvg patchelf addDriverRunpath ];
  buildInputs = [ libbpf elfutils zlib zstd fontconfig freetype libxkbcommon libxcb libx11 wayland ];
  # the compiler of the eBPF programs does not know this flag
  hardeningDisable = [ "zerocallusedregs" ];
  # the cargo hook asks for the system one; the other packages use the copy that comes with the crate
  preBuild = "export LIBSQLITE3_SYS_USE_PKG_CONFIG=0";

  postPatch = ''
    substituteInPlace crates/sysmand/src/collectors/gpu.rs \
      --replace-fail /usr/share/libdrm/amdgpu.ids ${libdrm}/share/libdrm/amdgpu.ids
  '';

  doCheck = false;
  # stage.sh lays out the same tree as the other packages
  installPhase = ''
    runHook preInstall
    bash dist/stage.sh target/*/release "" sysman wheel $out
    runHook postInstall
  '';

  # opened while running, so the linker does not record them
  postFixup = ''
    patchelf --add-rpath ${lib.makeLibraryPath [ libglvnd vulkan-loader wayland libxkbcommon libxcb libx11 ]} $out/bin/sysman
    addDriverRunpath $out/bin/sysman $out/bin/sysmand
  '';

  meta = {
    description = "System monitor for Linux: a metrics collector with crash log and history, and an app";
    homepage = "https://github.com/mah3uz/sysman";
    license = lib.licenses.mit;
    maintainers = [ { name = "Mahfuz Shaikh"; email = "mah3uz@gmail.com"; } ];
    mainProgram = "sysman";
    platforms = [ "x86_64-linux" "aarch64-linux" ];
  };
}
