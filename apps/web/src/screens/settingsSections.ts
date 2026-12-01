// Each Settings section's name and icon, shared by Settings' list and ⌘K.
import type { SettingsSection } from "../app/model";
import type { IconName } from "../ui/common";

export const SETTINGS_SECTION_INFO: Record<SettingsSection, { title: string; icon: IconName }> = {
  general: { title: "General", icon: "gear" },
  subscriptions: { title: "Subscriptions", icon: "cube" },
  notifications: { title: "Notifications", icon: "bell" },
  archive: { title: "Archive", icon: "archive" },
  advanced: { title: "Advanced", icon: "console" },
};
