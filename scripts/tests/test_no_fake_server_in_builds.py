"""No shipped build compiles the core's fake server (crates/teamcraft-core/src/api/fake.rs).

The fake server only exists in the core's own tests and with its `test-support` feature, which is for
dev-dependencies: cargo leaves those out of every build that isn't a test, an example or a bench. A
normal or build dependency, or a feature forwarding it, would put it into the apps, also through the
workspace's feature unification.
"""
import pathlib
import tomllib
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]
CORE = "teamcraft-core"
TEST_FEATURE = "test-support"
SKIPPED_DIRS = {".claude", "node_modules", "target", "vendor"}


def manifests():
    """Every Cargo.toml of the repository, as (path, parsed table)."""
    for path in ROOT.rglob("Cargo.toml"):
        if not SKIPPED_DIRS.intersection(path.relative_to(ROOT).parts):
            yield path.relative_to(ROOT), tomllib.loads(path.read_text(encoding="utf-8"))


def violations(manifest):
    """Where `manifest` turns the fake server on for a build that isn't a test."""
    tables = [("", manifest), ("workspace.", manifest.get("workspace", {}))]
    tables += [(f"target.{cfg}.", table) for cfg, table in manifest.get("target", {}).items()]
    for prefix, table in tables:
        for kind in ("dependencies", "build-dependencies"):
            for name, dependency in table.get(kind, {}).items():
                if not isinstance(dependency, dict):
                    continue
                if dependency.get("package", name) == CORE and TEST_FEATURE in dependency.get("features", []):
                    yield f"{prefix}{kind}.{name}"
    own = manifest.get("package", {}).get("name") == CORE
    for feature, enables in manifest.get("features", {}).items():
        forwarded = {f"{CORE}/{TEST_FEATURE}", f"{CORE}?/{TEST_FEATURE}"}
        if own:
            forwarded.add(TEST_FEATURE)
        if forwarded.intersection(enables):
            yield f"features.{feature}"


class NoFakeServerInBuilds(unittest.TestCase):
    def test_no_manifest_turns_it_on(self):
        found = [f"{path}: {where}" for path, manifest in manifests() for where in violations(manifest)]
        self.assertEqual(found, [])

    def test_the_module_is_gated(self):
        api = (ROOT / "crates" / CORE / "src" / "api" / "mod.rs").read_text(encoding="utf-8")
        self.assertIn(f'#[cfg(any(test, feature = "{TEST_FEATURE}"))]\npub mod fake;', api)

    def test_violations_are_found(self):
        manifest = tomllib.loads(
            """
            [features]
            demo = ["teamcraft-core/test-support"]
            [dependencies]
            teamcraft-core = { path = "x", features = ["ui", "test-support"] }
            [target.'cfg(unix)'.build-dependencies]
            core = { package = "teamcraft-core", path = "x", features = ["test-support"] }
            [dev-dependencies]
            teamcraft-core = { path = "x", features = ["test-support"] }
            """
        )
        self.assertEqual(
            list(violations(manifest)),
            ["dependencies.teamcraft-core", "target.cfg(unix).build-dependencies.core", "features.demo"],
        )


if __name__ == "__main__":
    unittest.main()
