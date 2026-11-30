import type { RelayClientDeviceRecord } from "@t3tools/contracts/relay";
import { describe, expect, it } from "vite-plus/test";

import {
  mobileClientNotificationDetail,
  mobileClientPlatformLabel,
  mobileClientUpdatedAtLabel,
} from "./MobileClientsUserProfilePage.logic";

function device(overrides: Partial<RelayClientDeviceRecord> = {}): RelayClientDeviceRecord {
  return {
    deviceId: "device-1",
    label: "Julius’s iPhone",
    platform: "ios",
    iosMajorVersion: 18,
    appVersion: "1.2.3",
    notifications: {
      enabled: true,
      notifyOnApproval: true,
      notifyOnInput: false,
      notifyOnCompletion: true,
      notifyOnFailure: false,
    },
    liveActivities: { enabled: true },
    updatedAt: "2026-06-21T12:00:00.000Z",
    ...overrides,
  };
}

describe("mobile client presentation", () => {
  it("describes the client platform and enabled notification events", () => {
    const client = device();

    expect(mobileClientPlatformLabel(client)).toBe("iOS 18 · T3 Code 1.2.3");
    expect(mobileClientNotificationDetail(client)).toBe(
      "Alerts enabled for approvals, completions.",
    );
  });

  it("labels Android devices without displaying an iOS version", () => {
    expect(
      mobileClientPlatformLabel(
        device({ platform: "android", iosMajorVersion: null, androidApiLevel: 36 }),
      ),
    ).toBe("Android · T3 Code 1.2.3");
  });

  it("distinguishes disabled notifications from an empty event selection", () => {
    expect(
      mobileClientNotificationDetail(
        device({ notifications: { ...device().notifications, enabled: false } }),
      ),
    ).toBe("Push notifications are disabled on this device.");
    expect(
      mobileClientNotificationDetail(
        device({
          notifications: {
            enabled: true,
            notifyOnApproval: false,
            notifyOnInput: false,
            notifyOnCompletion: false,
            notifyOnFailure: false,
          },
        }),
      ),
    ).toBe("Push notifications are enabled, but no alert types are selected.");
  });

  it("handles missing app versions and invalid update timestamps", () => {
    expect(mobileClientPlatformLabel(device({ iosMajorVersion: null }))).toBe(
      "iOS · T3 Code 1.2.3",
    );
    expect(mobileClientPlatformLabel(device({ appVersion: null }))).toBe("iOS 18");
    expect(mobileClientUpdatedAtLabel("not-a-date", "en-US", "locale")).toBe(
      "Update time unavailable",
    );
  });

  it("labels Android clients without an iOS version", () => {
    expect(
      mobileClientPlatformLabel(
        device({ platform: "android", iosMajorVersion: null, appVersion: "2.0.0" }),
      ),
    ).toBe("Android · T3 Code 2.0.0");
  });
});

describe("mobileClientUpdatedAtLabel", () => {
  it("formats the date in the given formatting locale", () => {
    const updatedAt = "2026-11-03T15:05:00Z";
    const label = (locale: string) =>
      `Updated ${new Intl.DateTimeFormat(locale, { dateStyle: "medium", timeStyle: "short" }).format(new Date(updatedAt))}`;

    expect(mobileClientUpdatedAtLabel(updatedAt, "de", "locale")).toBe(label("de"));
    expect(mobileClientUpdatedAtLabel(updatedAt, "ja", "locale")).toBe(label("ja"));
  });

  it("follows the Time format setting", () => {
    const afternoon = new Date(2026, 10, 3, 15, 5).toISOString();
    expect(mobileClientUpdatedAtLabel(afternoon, "en-US", "24-hour")).toContain("15:05");
    expect(mobileClientUpdatedAtLabel(afternoon, "de", "12-hour")).toMatch(/3:05\s?PM/);
  });
});
