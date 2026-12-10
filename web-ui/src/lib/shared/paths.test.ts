import { describe, expect, it } from "vitest";
import {
  ancestors,
  basename,
  dirname,
  isAbsolute,
  isRoot,
  isUnder,
  isWindowsHost,
  joinPath,
  parentName,
  relativeTo,
  rootOf,
  trimSlash,
} from "./paths";

describe("isWindowsHost", () => {
  it("reads a drive or UNC root as a Windows host, nothing else", () => {
    for (const p of ["C:/Users/me", "c:/", "C:", "//srv/share", "//srv/share/x"]) expect(isWindowsHost(p), p).toBe(true);
    for (const p of ["/home/u", "/", "", "rel/x", "//srv", "/c:/x"]) expect(isWindowsHost(p), p).toBe(false);
  });
});

describe("a root with and without its trailing slash", () => {
  it("is one folder to isUnder and relativeTo", () => {
    expect(isUnder("//srv/share", "//srv/share/")).toBe(true);
    expect(isUnder("//srv/share/", "//srv/share")).toBe(true);
    expect(isUnder("//srv/share/x/a.txt", "//srv/share")).toBe(true);
    expect(relativeTo("//srv/share/", "//srv/share")).toBe(".");
    expect(relativeTo("//srv/share", "//srv/share/")).toBe(".");
    expect(relativeTo("//srv/share/x/a.txt", "//srv/share")).toBe("x/a.txt");
    expect(isUnder("C:", "C:/")).toBe(true);
    expect(isUnder("C:/", "C:")).toBe(true);
    expect(relativeTo("C:/", "C:")).toBe(".");
    expect(relativeTo("C:/x/a.rs", "C:")).toBe("x/a.rs");
    expect(relativeTo("c:", "C:/")).toBe(".");
    // A share's root is not a sibling share.
    expect(isUnder("//srv/shared", "//srv/share")).toBe(false);
  });
});

describe("parentName", () => {
  it("names the containing folder, or the root itself", () => {
    expect(parentName("/a/b.rs")).toBe("a");
    expect(parentName("/b.rs")).toBe("/");
    expect(parentName("C:/a.rs")).toBe("C:/");
    expect(parentName("//srv/share/a.rs")).toBe("//srv/share/");
    expect(parentName("src/a.rs")).toBe("src");
    expect(parentName("a.rs")).toBe("/");
  });
});

describe("daemon wire paths", () => {
  it("finds the root of every host form", () => {
    expect(rootOf("/home/u/x")).toBe("/");
    expect(rootOf("C:/Users/me")).toBe("C:/");
    expect(rootOf("C:")).toBe("C:/");
    expect(rootOf("//srv/share/dir")).toBe("//srv/share/");
    expect(rootOf("//srv/share")).toBe("//srv/share/");
    expect(rootOf("rel/x")).toBe("");
    expect(isAbsolute("C:/x")).toBe(true);
    expect(isAbsolute("x/C:/y")).toBe(false);
  });

  it("treats roots as roots", () => {
    for (const r of ["/", "C:/", "C:", "//srv/share", "//srv/share/"]) expect(isRoot(r)).toBe(true);
    expect(isRoot("C:/x")).toBe(false);
    expect(basename("C:/")).toBe("");
    expect(dirname("C:/")).toBe("C:/");
    expect(dirname("/")).toBe("/");
    expect(trimSlash("C:/")).toBe("C:/");
    expect(trimSlash("/a/b/")).toBe("/a/b");
  });

  it("splits and joins without crossing a root", () => {
    expect(basename("/a/b.txt")).toBe("b.txt");
    expect(basename("C:/Users/me/")).toBe("me");
    expect(dirname("/a")).toBe("/");
    expect(dirname("C:/Users")).toBe("C:/");
    expect(dirname("C:/Users/me/x.rs")).toBe("C:/Users/me");
    expect(dirname("//srv/share/d/f")).toBe("//srv/share/d");
    expect(dirname("//srv/share/d")).toBe("//srv/share/");
    expect(joinPath("C:/", "x")).toBe("C:/x");
    expect(joinPath("/a", "b")).toBe("/a/b");
  });

  it("relates paths to a workspace root", () => {
    expect(isUnder("C:/ws/src/a.rs", "C:/ws")).toBe(true);
    expect(isUnder("C:/wsx/a.rs", "C:/ws")).toBe(false);
    expect(isUnder("C:/anything", "C:/")).toBe(true);
    expect(relativeTo("C:/ws/src/a.rs", "C:/ws/")).toBe("src/a.rs");
    expect(relativeTo("/ws", "/ws")).toBe(".");
    expect(relativeTo("/other", "/ws")).toBeNull();
    expect(relativeTo("/etc/x", "/")).toBe("etc/x");
  });

  it("matches Windows paths regardless of case, keeping the child's case", () => {
    expect(isUnder("C:/Users/me/proj/a.rs", "C:/users/me/proj")).toBe(true);
    expect(isUnder("C:/users/me/proj", "C:/Users/Me/Proj/")).toBe(true);
    expect(isUnder("C:/Users/me/projx", "C:/users/me/proj")).toBe(false);
    expect(relativeTo("C:/Users/Me/Proj/Src/A.rs", "C:/users/me/proj")).toBe("Src/A.rs");
    expect(relativeTo("C:/USERS", "C:/users")).toBe(".");
    expect(isUnder("//SRV/Share/d/f", "//srv/share/D")).toBe(true);
    expect(relativeTo("//srv/share/D/F.txt", "//SRV/SHARE/d")).toBe("F.txt");
    // A character whose upper case is longer keeps the slice aligned.
    expect(relativeTo("C:/Straße/X.txt", "C:/straße")).toBe("X.txt");
    expect(isUnder("C:/x/a", "D:/x")).toBe(false);
  });

  it("keeps POSIX paths case-sensitive", () => {
    expect(isUnder("/Users/me/a", "/users/me")).toBe(false);
    expect(relativeTo("/W/a", "/w")).toBeNull();
    expect(relativeTo("/w/A", "/w")).toBe("A");
  });

  it("lists breadcrumbs from the root", () => {
    expect(ancestors("C:/Users/me")).toEqual(["C:/", "C:/Users", "C:/Users/me"]);
    expect(ancestors("/a/b")).toEqual(["/", "/a", "/a/b"]);
    expect(ancestors("/")).toEqual(["/"]);
  });
});
