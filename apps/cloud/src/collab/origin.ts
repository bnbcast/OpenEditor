/** Browser origins allowed to call the API (CORS) and to open collaboration sockets. */
export function isAllowedOrigin(origin: string): boolean {
  return (
    origin === 'https://localhost' || // Capacitor Android APK origin
    origin === 'app://openreel' || // Electron desktop app origin
    origin === 'tauri://localhost' || // Tauri desktop app origin on macOS/Linux
    origin === 'http://tauri.localhost' || // Tauri 2 origin on Windows/Android (default http scheme; no useHttpsScheme)
    /^http:\/\/localhost:\d+$/.test(origin) ||
    /\.openreel-studio\.pages\.dev$/.test(origin) ||
    origin === 'https://openreel-studio.pages.dev' ||
    /\.openreel\.video$/.test(origin) ||
    origin === 'https://app.openreel.video' ||
    origin === 'https://studio.openreel.video'
  );
}
