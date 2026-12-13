// Each Settings section's name and icon, shared by Settings' list and ⌘K.
export const SETTINGS_SECTION_INFO = {
  general: { title: "General", icon: "gear" },
  subscriptions: { title: "Subscriptions", icon: "cube" },
  notifications: { title: "Notifications", icon: "bell" },
  archive: { title: "Archive", icon: "archive" },
  advanced: { title: "Advanced", icon: "console" },
} as const;

export type SettingsSection = keyof typeof SETTINGS_SECTION_INFO;
export const SETTINGS_SECTIONS = Object.keys(SETTINGS_SECTION_INFO) as SettingsSection[];
