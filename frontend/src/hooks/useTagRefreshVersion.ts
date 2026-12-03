import { useEffect, useRef } from "react";
import { useTaskCompletionVersion } from "../TaskEventsContext";
import { useTagStore } from "../stores/useTagStore";

/** Both manual tag edits and background tagging can change membership. */
export function useTagRefreshVersion() {
  const localVersion = useTagStore((state) => state.version);
  const taskVersion = useTaskCompletionVersion([
    "scan",
    "process_media",
    "auto_tag_custom",
    "run_processor",
    "run_processor_for_media",
  ]);
  return localVersion + taskVersion;
}

export function useRefreshOnTagChanges(refresh: () => void, enabled = true) {
  const version = useTagRefreshVersion();
  const seen = useRef(version);
  useEffect(() => {
    if (seen.current === version) return;
    seen.current = version;
    if (enabled) refresh();
  }, [version, refresh, enabled]);
}
