// Keep Cargo flags local to deployment builds. Encoded flags may contain spaces.
export function staticRuntimeEnv(target, env = process.env) {
  const flags = env.CARGO_ENCODED_RUSTFLAGS?.split("\x1f").filter(Boolean)
    ?? (env.RUSTFLAGS ?? "").split(/\s+/).filter(Boolean);
  return {
    ...env, CARGO_TARGET_DIR: target,
    CARGO_ENCODED_RUSTFLAGS: [...flags, "-C", "target-feature=+crt-static"].join("\x1f"),
  };
}
