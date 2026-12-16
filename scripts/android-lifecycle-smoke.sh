#!/usr/bin/env bash
# Runs only against a fresh, isolated CI AVD. Never select a connected phone.
set -euo pipefail

if (( $# < 2 || $# > 3 )) || [[ ! "$1" =~ ^(4096|16384)$ ]] || [[ ! "$2" =~ ^[A-Za-z0-9._-]+$ ]] || [[ ! "${3:-5}" =~ ^[1-9][0-9]*$ ]]; then
    echo "Usage: $0 <4096|16384> <fresh-avd-name> [expected-test-count]" >&2
    exit 2
fi
expected_page=$1
avd_name=$2
expected_tests=${3:-6}
sdk_root=${ANDROID_SDK_ROOT:-${ANDROID_HOME:?ANDROID_HOME or ANDROID_SDK_ROOT is required}}
adb=("$sdk_root/platform-tools/adb" -s emulator-5554)
emulator="$sdk_root/emulator/emulator"
command -v timeout >/dev/null

# Refuse to inspect or terminate an emulator started by another invocation.
if timeout 15s "$sdk_root/platform-tools/adb" devices | grep -Eq '^emulator-5554[[:space:]]'; then
    echo "emulator-5554 is already in use; refusing to touch it" >&2
    exit 1
fi

for log in android-instrumentation.log android-logcat.log android-crashes.log android-emulator.log android-install.log android-readiness.log; do
    : > "$log"
done
"$emulator" -list-avds > android-avds.log 2>&1
if ! tr -d '\r' < android-avds.log | grep -Fxq "$avd_name"; then
    cat android-avds.log >&2
    echo "Fresh AVD $avd_name is not visible to the emulator; use the same ANDROID_AVD_HOME when creating and launching it" >&2
    exit 1
fi
emulator_pid=
cleanup() {
    result=$?
    trap - EXIT
    set +e
    if [[ -n "$emulator_pid" ]]; then
        timeout 15s "${adb[@]}" logcat -d > android-logcat.log 2>&1
        timeout 15s "${adb[@]}" logcat -d -b crash > android-crashes.log 2>&1
        cat android-crashes.log
        if kill -0 "$emulator_pid" 2>/dev/null; then
            timeout 10s "${adb[@]}" emu kill
            shutdown_deadline=$((SECONDS + 20))
            while kill -0 "$emulator_pid" 2>/dev/null && (( SECONDS < shutdown_deadline )); do sleep 1; done
            if kill -0 "$emulator_pid" 2>/dev/null; then kill -KILL "$emulator_pid"; fi
        fi
        wait "$emulator_pid" 2>/dev/null
    fi
    exit "$result"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

"$emulator" -port 5554 -avd "$avd_name" -no-window -no-snapshot \
    -gpu swiftshader_indirect -noaudio -no-boot-anim -memory 4096 -cores 2 \
    > android-emulator.log 2>&1 &
emulator_pid=$!

# sys.boot_completed can precede working package/input services on the 16 KiB
# image. Retry readiness only; APK installation and every test still fail hard.
boot_deadline=$((SECONDS + 600))
ready=false
while (( SECONDS < boot_deadline )); do
    if ! kill -0 "$emulator_pid" 2>/dev/null; then
        cat android-emulator.log >&2
        echo "Android emulator exited before framework readiness" >&2
        exit 1
    fi
    booted=$(timeout 15s "${adb[@]}" shell getprop sys.boot_completed 2>> android-readiness.log | tr -d '\r\n') || booted=
    if [[ "$booted" == 1 ]] \
        && timeout 15s "${adb[@]}" shell pm path android 2>> android-readiness.log | grep -q '^package:' \
        && timeout 15s "${adb[@]}" shell input keyevent 82 >> android-readiness.log 2>&1 \
        && timeout 15s "${adb[@]}" shell settings put global window_animation_scale 0.0 >> android-readiness.log 2>&1 \
        && timeout 15s "${adb[@]}" shell settings put global transition_animation_scale 0.0 >> android-readiness.log 2>&1 \
        && timeout 15s "${adb[@]}" shell settings put global animator_duration_scale 0.0 >> android-readiness.log 2>&1; then
        ready=true
        break
    fi
    sleep 2
done
if [[ "$ready" != true ]]; then
    cat android-readiness.log >&2
    echo "Android framework/input services were not ready within 600 seconds" >&2
    exit 1
fi

actual_page=$(timeout 15s "${adb[@]}" shell getconf PAGE_SIZE | tr -d '\r\n')
if [[ "$actual_page" != "$expected_page" ]]; then
    echo "Expected page size $expected_page; emulator reports $actual_page" >&2
    exit 1
fi
timeout 120s "${adb[@]}" install -r android/app/build/outputs/apk/universal/debug/app-universal-debug.apk 2>&1 | tee -a android-install.log
timeout 120s "${adb[@]}" install -r android/app/build/outputs/apk/androidTest/universal/debug/app-universal-debug-androidTest.apk 2>&1 | tee -a android-install.log
timeout 240s "${adb[@]}" shell am instrument -w -r \
    io.github.flochiii.stutterwatch.debug.test/androidx.test.runner.AndroidJUnitRunner 2>&1 | tee android-instrumentation.log
if ! tr -d '\r' < android-instrumentation.log | grep -qx "OK ($expected_tests tests)"; then
    echo "Instrumentation did not pass all $expected_tests expected tests" >&2
    exit 1
fi
