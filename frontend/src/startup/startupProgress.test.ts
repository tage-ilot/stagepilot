import { describe, expect, it } from "vitest";

import {
  deriveStartupPhase,
  startupPresentation,
  type StartupProgressInput,
} from "./startupProgress";

const startingInput: StartupProgressInput = {
  supervisorState: "starting",
  applicationStateLoaded: false,
  connectionEstablished: false,
  retrying: false,
  startupAttempt: 0,
};

describe("startup phase model", () => {
  it.each([
    [{ ...startingInput, supervisorState: null }, 0, "initializing"],
    [{ ...startingInput, supervisorState: null }, 500, "starting-backend"],
    [startingInput, 500, "starting-backend"],
    [{ ...startingInput, supervisorState: "ready" }, 500, "backend-ready"],
    [{ ...startingInput, supervisorState: "external" }, 500, "backend-ready"],
    [{ ...startingInput, connectionEstablished: true }, 500, "loading-state"],
    [{ ...startingInput, applicationStateLoaded: true }, 500, "preparing-dashboard"],
    [{ ...startingInput, supervisorState: "failed" }, 500, "failed"],
    [{ ...startingInput, supervisorState: "stopped" }, 500, "failed"],
    [
      { ...startingInput, supervisorState: "failed", retrying: true, startupAttempt: 1 },
      500,
      "starting-backend",
    ],
  ] satisfies [StartupProgressInput, number, string][])(
    "derives %s at %i ms as %s",
    (input, elapsedMs, expected) => {
      expect(deriveStartupPhase(input, elapsedMs)).toBe(expected);
    },
  );

  it("uses honest delayed, failure, retry, and ready language", () => {
    expect(
      startupPresentation({
        phase: "starting-backend",
        totalElapsedMs: 10_000,
        retrying: false,
      }),
    ).toMatchObject({ tone: "delayed", headline: expect.stringContaining("longer") });
    expect(
      startupPresentation({
        phase: "starting-backend",
        totalElapsedMs: 10_000,
        retrying: true,
      }),
    ).toMatchObject({ headline: "Retrying the engine" });
    // The slow threshold follows what this device expects (twice the expected time, at least 8 s).
    expect(
      startupPresentation({ phase: "starting-backend", totalElapsedMs: 10_000, retrying: false, slowAfterMs: 13_000 }),
    ).toMatchObject({ tone: "normal", headline: "Starting the engine" });
    expect(
      startupPresentation({ phase: "starting-backend", totalElapsedMs: 13_000, retrying: false, slowAfterMs: 13_000 }),
    ).toMatchObject({ tone: "delayed" });
    expect(
      startupPresentation({ phase: "failed", totalElapsedMs: 10_000, retrying: false }),
    ).toMatchObject({ tone: "failed", moving: false });
    expect(
      startupPresentation({ phase: "complete", totalElapsedMs: 10_000, retrying: false }),
    ).toMatchObject({ tone: "complete", moving: false });
  });
});
