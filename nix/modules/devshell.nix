{ inputs, ... }:
{
  perSystem = { config, self', pkgs, lib, ... }: {
    devShells.default = pkgs.mkShell {
      name = "zzl-llgen-shell";
      inputsFrom = [
        self'.devShells.rust
        config.pre-commit.devShell
      ];
      packages = with pkgs; [
        just
        nixd
        bacon
        config.process-compose.cargo-doc-live.outputs.package
      ];
    };
  };
}
