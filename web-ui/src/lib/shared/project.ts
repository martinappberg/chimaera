/**
 * The project's public addresses, and the one bug-report link. The link
 * pre-fills the issue form (`.github/ISSUE_TEMPLATE/bug_report.yml`) with
 * the running version and an OS name — nothing else, never a path, hostname
 * or username, since the URL lands in a browser and on GitHub.
 */

export const REPO_URL = "https://github.com/martinappberg/chimaera";

/** A version or build string kept to the characters one can contain. */
function cleanVersion(v: string): string {
  return v.replace(/[^A-Za-z0-9.+\-· ]/g, "").trim().slice(0, 64);
}

/** A new issue on the bug-report form, its version and OS fields filled
 *  when known. */
export function bugReportUrl({ version, os }: { version?: string | null; os?: string | null }): string {
  let url = `${REPO_URL}/issues/new?template=bug_report.yml`;
  const v = version ? cleanVersion(version) : "";
  if (v !== "") url += `&version=${encodeURIComponent(v)}`;
  const o = os ? osName(os) : null;
  if (o !== null) url += `&os=${encodeURIComponent(o)}`;
  return url;
}

/** An OS family name from a platform or user-agent string, or null. Only
 *  these names ever leave: the raw string can carry more than the OS. */
export function osName(platform: string): string | null {
  const p = platform.toLowerCase();
  if (/android/.test(p)) return "Android";
  if (/iphone|ipad|ios/.test(p)) return "iOS";
  if (/mac/.test(p)) return "macOS";
  if (/win/.test(p)) return "Windows";
  if (/linux|x11|cros|bsd/.test(p)) return "Linux";
  return null;
}

/** This browser's OS family, or null when it can't tell. */
export function currentOs(): string | null {
  if (typeof navigator === "undefined") return null;
  const uaData = (navigator as Navigator & { userAgentData?: { platform?: string } }).userAgentData;
  return osName(uaData?.platform || navigator.platform || navigator.userAgent || "");
}
