{
  lib,
  rustPlatform,
}:

let
  cargoToml = builtins.fromTOML (builtins.readFile ./Cargo.toml);
in
rustPlatform.buildRustPackage {
  pname = cargoToml.package.name;
  version = cargoToml.package.version;

  src = lib.fileset.toSource {
    root = ./.;
    fileset = lib.fileset.unions [
      ./Cargo.toml
      ./Cargo.lock
      ./src
      ./tests
    ];
  };

  cargoLock.lockFile = ./Cargo.lock;

  # Unit tests use fixtures only; no network access is needed.
  doCheck = true;

  meta = {
    description = "Archive ClassDojo story posts (text, photos, videos) into per-day folders";
    mainProgram = "classdojo-dl";
    platforms = [
      "aarch64-darwin"
      "x86_64-linux"
    ];
  };
}
