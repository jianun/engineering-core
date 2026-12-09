# Android profile

Engineering Core is platform-neutral. Everything specific to Android lives in this optional profile and in `src/discovery/android.rs`. The profile adds one helper script, `eng-device-test.sh`, which runs a native test binary on an adb device and returns the test's **real exit status**.

## Why

A common AOSP setup builds with `mm` and runs tests on a device. Two problems make plain scripts a poor basis for verification:

- Scripts that wrap the device run often swallow a failing test and exit 0, so "passed" says nothing about the tests.
- A device that is offline is not a code failure, but a script cannot say so.

`eng-device-test.sh` returns the test binary's own exit status (`0` = passed), and exits **69** when the device is unavailable (no `adb`, no device, connection lost). Engineering Core reports 69 as `blocked`, and Pi asks you to restore the device instead of changing code.

## Install

```bash
eng setup --profile android     # installs ~/.config/engineering-core/helpers/eng-device-test.sh
eng env stage NAME              # copies the helpers into the environment (attaching does this too)
```

After upgrading eng, refresh the script with `eng setup --profile android --upgrade` (a copy you edited is kept; the new version is written next to it as `*.eng-new`), then `eng env stage NAME`.

Helpers are plain files in `~/.config/engineering-core/helpers/`. `eng env attach`, `eng env register` and `eng env stage` copy them into the environment's private mailbox (`<mailbox>/bin/`, mode 0700), which the build container already sees. Nothing is added to your source repository. Reserved runner script names, symlinks, files over 1 MiB and unsafe names are never staged, and a helper you delete is removed from the environment at the next stage.

## Use it in a module

```bash
cd ~/Phoenix_workspace/phx-aosp/vendor/ford/hardware/tcu/soa-proxy
mv .pi/engineering.json .pi/engineering.json.old        # init never overwrites a configuration
eng init \
  --build-cmd 'mm ford.hardware.tcu.soa.proxy-unittests' \
  --test-cmd  'helper:eng-device-test.sh ford.hardware.tcu.soa.proxy-unittests' \
  --timeout 3600
eng preview test && eng trust
```

`--build-cmd` and `--test-cmd` take a command line (quotes only, no shell expansion). In an AOSP checkout they run from `$ANDROID_BUILD_TOP`, as when typed in the lunch'ed shell (`--from-module` runs them from the module instead). A first word `helper:NAME` runs the staged helper with bash. `init` also adds `"requires": {"test": ["build"]}`, so a test result counts only after a build of the same code.

The resulting `.pi/engineering.json`:

```json
{
  "environment": "phoenix",
  "requires": { "test": ["build"] },
  "tasks": {
    "build": [["bash", "-c", "cd -- \"${ANDROID_BUILD_TOP:?...}\" && exec 'mm' 'ford.hardware.tcu.soa.proxy-unittests'"]],
    "test":  [["bash", "-c", "cd -- \"${ANDROID_BUILD_TOP:?...}\" && exec 'bash' '<mailbox>/bin/eng-device-test.sh' 'ford.hardware.tcu.soa.proxy-unittests'"]]
  },
  "timeout_seconds": 3600
}
```

The staged helper lies under your checkout, so `eng trust` hashes it like any referenced script. If it changes, you must approve again.

## Daily use

```bash
eng run build            # or let Pi do it: build first, then test
eng run test             # runs on the device
eng evidence             # verified only when build and test are verified on the current code
```

| Result | Meaning |
|---|---|
| `test: verified` | The test binary passed on the device, after a build of this very code |
| `test: failed` | The test binary exited non-zero; see the log |
| `test: blocked` | Exit 69: the device is unavailable. Not a code failure |
| `test: unmet` | The test ran without a build of the same code before it |

## What the script does

1. Finds `adb`. A `host:port` `ANDROID_SERIAL` (for example `10.1.0.10:5555`) is `adb connect`ed first; a failing connect is tolerated when the device is reachable anyway.
2. Waits up to 30 s for the device (`ENG_DEVICE_WAIT`), then reads its ABI and picks the matching binary from `$ANDROID_PRODUCT_OUT/testcases/NAME/ARCH/NAME` (`arm64` before `arm` on arm64 devices, and so on).
3. Pushes it to `/data/local/tmp/eng-device-test/` (`ENG_DEVICE_DIR`), runs it, and streams its output.
4. Returns the test's status, which is passed in-band so that it survives older adb versions. If the connection is lost before the status arrives, it exits 69. The device directory is cleaned up afterwards.

Arguments for the test binary go after `--`: `helper:eng-device-test.sh my.unittests -- --gtest_filter=Suite.*`.

Exit status: the test's own status; **69** device unavailable; **2** usage error or the binary has not been built (run the build first).

## Coverage

Coverage is the third standard task: it is reported next to the verdict and is never part of it. Keep your existing script for it, and let `eng init` add it:

```bash
eng init --build-cmd '…' --test-cmd '…' --coverage-script soa_proxy_unit_test.sh
```

This writes the task and `"requires": {"test": ["build"], "coverage": ["test"]}`, so coverage counts only after the device tests passed on the same code. That matters here: `get_coverage.sh` reports a failing test only as a warning and still exits 0, so on its own it would produce a report from a failing run. Run the three in order (`eng run build`, `eng run test`, `eng run coverage`); Pi does the same when you ask for coverage. The coverage script does its own `CLANG_COVERAGE=true` build, separate from `build`.

## Limits

- It runs the plain (non-coverage) test binary. Switching between a plain and a `CLANG_COVERAGE=true` build changes build flags and can trigger a rebuild; that cost is yours to judge.
- Native gtest binaries only. Tests that need `atest`/Tradefed are out of scope.
- Verified on a real device (soa-proxy, arm64, `10.1.0.10:5555`, 717 tests through the `phoenix` runner) and, in the automated tests, against a fake `adb`. Other devices, ABIs or adb versions may differ; please report differences.
