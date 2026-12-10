import { describe, expect, it } from "vitest";
import { secretAutocomplete } from "./codeField";

describe("secretAutocomplete", () => {
  it("offers mailed codes to a passcode prompt", () => {
    expect(secretAutocomplete("Passcode or option (1-3): ")).toBe("one-time-code");
    expect(secretAutocomplete("Verification code:")).toBe("one-time-code");
  });

  it("leaves password prompts alone", () => {
    expect(secretAutocomplete("(martin@login.example) Password: ")).toBe("off");
    expect(secretAutocomplete("Enter passphrase for key '/Users/m/.ssh/id_ed25519': ")).toBe("off");
  });
});
