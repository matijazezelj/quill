import { Action, ActionPanel, closeMainWindow, Icon, List, showToast, Toast } from "@raycast/api";
import { useEffect, useState } from "react";
import { HistoryEntry, NotRunningError, openAndFocus, request } from "./quill";

const LIMIT = 50;

export default function Command() {
  const [query, setQuery] = useState("");
  const [entries, setEntries] = useState<HistoryEntry[]>([]);
  const [error, setError] = useState<Error>();
  const [isLoading, setIsLoading] = useState(true);

  useEffect(() => {
    let current = true;
    setIsLoading(true);
    request<HistoryEntry[]>("history_search", { query, limit: LIMIT })
      .then((found) => {
        if (!current) return;
        setEntries(found);
        setError(undefined);
      })
      .catch((e) => current && setError(e as Error))
      .finally(() => current && setIsLoading(false));
    // A newer query supersedes this one; ignore its late answer.
    return () => {
      current = false;
    };
  }, [query]);

  async function open(entry: HistoryEntry) {
    try {
      await openAndFocus(entry.url, true);
      await closeMainWindow({ clearRootSearch: true });
    } catch (e) {
      await showToast({ style: Toast.Style.Failure, title: "Couldn't open in quill", message: (e as Error).message });
    }
  }

  return (
    <List
      isLoading={isLoading}
      filtering={false}
      throttle
      onSearchTextChange={setQuery}
      searchBarPlaceholder="Search quill history"
    >
      {error ? (
        <List.EmptyView
          icon={Icon.XMarkCircle}
          title={error instanceof NotRunningError ? "Quill isn't running" : "Couldn't reach quill"}
          description={error instanceof NotRunningError ? undefined : error.message}
        />
      ) : (
        entries.map((entry) => (
          <List.Item
            key={entry.url}
            icon={Icon.Clock}
            title={entry.title || entry.url}
            subtitle={entry.title ? entry.url : undefined}
            accessories={[{ date: new Date(entry.visited_at * 1000) }]}
            actions={
              <ActionPanel>
                <Action title="Open in New Tab" icon={Icon.Globe} onAction={() => open(entry)} />
              </ActionPanel>
            }
          />
        ))
      )}
    </List>
  );
}
