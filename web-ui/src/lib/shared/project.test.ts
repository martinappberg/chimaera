import { describe, expect, it } from "vitest";

import { bugReportUrl, osName, REPO_URL } from "./project";

describe("bugReportUrl", () => {
  it("fills the version and OS fields of the bug-report form", () => {
    expect(bugReportUrl({ version: "0.81.2", os: "macOS" })).toBe(
      `${REPO_URL}/issues/new?template=bug_report.yml&version=0.81.2&os=macOS`,
    );
  });

  it("encodes a dev build string", () => {
    expect(bugReportUrl({ version: "dev·7893cc4-dirty", os: "Linux" })).toBe(
      `${REPO_URL}/issues/new?template=bug_report.yml&version=dev%C2%B77893cc4-dirty&os=Linux`,
    );
  });

  it("leaves out what it doesn't know", () => {
    expect(bugReportUrl({ version: null, os: null })).toBe(`${REPO_URL}/issues/new?template=bug_report.yml`);
    expect(bugReportUrl({})).toBe(`${REPO_URL}/issues/new?template=bug_report.yml`);
  });

  it("never carries a path, hostname or query characters in the version", () => {
    const url = bugReportUrl({ version: "1.0/../Users/me?x=1&y", os: "Win32" });
    expect(url).toBe(`${REPO_URL}/issues/new?template=bug_report.yml&version=1.0..Usersmex1y&os=Windows`);
  });

  it("sends only an OS family name, never the raw string", () => {
    expect(bugReportUrl({ os: "Mozilla/5.0 (X11; Linux x86_64) host-42" })).toBe(
      `${REPO_URL}/issues/new?template=bug_report.yml&os=Linux`,
    );
    expect(bugReportUrl({ os: "Plan 9" })).toBe(`${REPO_URL}/issues/new?template=bug_report.yml`);
  });
});

describe("osName", () => {
  it.each([
    ["MacIntel", "macOS"],
    ["macOS", "macOS"],
    ["Win32", "Windows"],
    ["Windows", "Windows"],
    ["Linux x86_64", "Linux"],
    ["Android", "Android"],
    ["iPhone", "iOS"],
  ])("%s → %s", (input, want) => {
    expect(osName(input)).toBe(want);
  });
});
