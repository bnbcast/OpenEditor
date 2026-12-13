import { app } from "electron";

// Fork hardening: crash reporting is LOCAL ONLY. This module previously
// POSTed error reports (message/stack/context + platform versions) to an
// external server (api.openreel.video/crash) on every uncaught error, with
// no opt-out. It now only logs to the local console. No network calls.

interface CrashReportInput {
  type: string;
  source: string;
  message: string;
  stack?: string;
  context?: unknown;
}

function describeError(value: unknown): { message: string; stack?: string } {
  if (value instanceof Error) {
    return { message: value.message || value.name || "Error", stack: value.stack };
  }
  if (typeof value === "object" && value !== null) {
    const maybe = value as { message?: unknown; stack?: unknown };
    if (typeof maybe.message === "string") {
      return {
        message: maybe.message,
        stack: typeof maybe.stack === "string" ? maybe.stack : undefined,
      };
    }
    try {
      return { message: JSON.stringify(value) };
    } catch {
      return { message: String(value) };
    }
  }
  return { message: String(value) };
}

export function reportError(report: CrashReportInput): void {
  // Local logging only — never transmitted off-device.
  console.error(
    `[${report.source}] ${report.type}: ${report.message}`,
    report.stack ?? "",
    report.context ?? "",
  );
}

export function initCrashReporter(): void {
  process.on("uncaughtException", (error) => {
    console.error("[main] uncaughtException:", error);
  });
  process.on("unhandledRejection", (reason) => {
    console.error("[main] unhandledRejection:", reason);
  });
  app.on("render-process-gone", (_event, _webContents, details) => {
    console.error(
      `[renderer] render-process-gone: ${details.reason} (exitCode ${details.exitCode})`,
    );
  });
  app.on("child-process-gone", (_event, details) => {
    console.error(
      `[${details.type ?? "child"}] child-process-gone: ${details.reason} (exitCode ${details.exitCode ?? "?"})`,
    );
  });
}
