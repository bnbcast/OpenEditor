import type { CapacitorConfig } from '@capacitor/cli';

const config: CapacitorConfig = {
  appId: 'video.openeditor.android',
  appName: 'OpenEditor',
  webDir: '../web/dist',
  server: {
    androidScheme: 'https',
    hostname: 'localhost',
  },
  android: {
    allowMixedContent: false,
  },
  plugins: {
    SplashScreen: {
      // Auto-hide: manual hide from JS is only a best-effort duplicate —
      // a failed chunk/plugin must never brick launch on the splash screen.
      launchAutoHide: true,
      backgroundColor: '#1C1C1E',
      showSpinner: false,
    },
    // setOverlaysWebView/setBackgroundColor unavailable on Android 15+, CSS insets are primary.
    StatusBar: {
      style: 'DARK',
      backgroundColor: '#1C1C1E',
      overlaysWebView: true,
    },
  },
};

export default config;
