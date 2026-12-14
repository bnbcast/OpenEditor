# OpenEditor native (P0 placeholder, PR-B): release minification is OFF
# (app/build.gradle minifyEnabled false), so nothing is required here yet.
# When minify is enabled (P3+), add keeps for the Kotlin entry activity
# and the JNI bridge classes; the Rust cdylib symbols are unaffected.
