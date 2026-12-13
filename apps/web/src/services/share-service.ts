import { SHARE_API_URL } from "../config/api-endpoints";

export interface ShareInfo {
  shareId: string;
  filename: string;
  size: number;
  expiresAt: number;
  expiresIn: number;
}

/**
 * The share lookup could not reach a share API at all: network failure, an
 * HTTP response that is not the share service's JSON (e.g. a static host
 * serving the SPA's index.html for /api/shares/...), or an unparseable body.
 * Carries a sanitized message only; the underlying failure is kept as `cause`
 * for debugging and must not be shown to users.
 */
export class ShareUnavailableError extends Error {
  constructor(
    message = "Sharing is not available on this deployment/server.",
    cause?: unknown,
  ) {
    super(message, cause !== undefined ? { cause } : undefined);
    this.name = "ShareUnavailableError";
  }
}

function isHtmlResponse(response: Response): boolean {
  const contentType = response.headers?.get?.("content-type")?.toLowerCase() ?? "";
  return contentType.includes("text/html");
}

function hasJsonErrorShape(body: unknown): boolean {
  return (
    typeof body === "object" &&
    body !== null &&
    !Array.isArray(body) &&
    (body as { error?: unknown }).error != null
  );
}

export async function getShareInfo(shareId: string): Promise<ShareInfo | null> {
  let response: Response;
  try {
    response = await fetch(`${SHARE_API_URL}/shares/${shareId}`);
  } catch (error) {
    // Network failure: no share service is reachable from this deployment.
    throw new ShareUnavailableError(undefined, error);
  }

  if (response.status === 410) {
    throw new Error("This share link has expired");
  }

  // A static/self-hosted deployment without the share API (or its Pages
  // Function binding) answers /api/shares/... with the SPA HTML fallback.
  // That is "sharing unavailable here", not a missing share or a JSON error.
  if (isHtmlResponse(response)) {
    throw new ShareUnavailableError();
  }

  let body: unknown;
  try {
    body = await response.json();
  } catch (error) {
    // Unparseable/non-JSON body (empty, plain text, truncated JSON, ...).
    // Never surface the raw SyntaxError message to the user.
    throw new ShareUnavailableError(undefined, error);
  }

  if (response.status === 404) {
    // Only the share service's own JSON { error } shape means "no such
    // share". Any other 404 body means this deployment has no share API.
    if (hasJsonErrorShape(body)) {
      return null;
    }
    throw new ShareUnavailableError();
  }

  if (!response.ok) {
    throw new ShareUnavailableError();
  }

  if (hasJsonErrorShape(body)) {
    // A 2xx carrying an API error object is not share info.
    throw new ShareUnavailableError();
  }

  return body as ShareInfo;
}

export function getShareDownloadUrl(shareId: string): string {
  return `${SHARE_API_URL}/shares/${shareId}/download`;
}

export function formatExpiresIn(expiresAt: number): string {
  const now = Date.now();
  const diff = expiresAt - now;

  if (diff <= 0) {
    return "Expired";
  }

  const hours = Math.floor(diff / (1000 * 60 * 60));
  const minutes = Math.floor((diff % (1000 * 60 * 60)) / (1000 * 60));

  if (hours > 0) {
    return `${hours}h ${minutes}m remaining`;
  }

  return `${minutes}m remaining`;
}

export function isShareExpired(expiresAt: number): boolean {
  return Date.now() > expiresAt;
}
