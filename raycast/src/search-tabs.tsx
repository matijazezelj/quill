import { Action, ActionPanel, closeMainWindow, Icon, List, showToast, Toast } from "@raycast/api";
import { useEffect, useState } from "react";
import { NotRunningError, request, Tab } from "./quill";

export default function Command() {
  const [tabs, setTabs] = useState<Tab[]>([]);
  const [error, setError] = useState<Error>();
  const [isLoading, setIsLoading] = useState(true);

  async function load() {
    try {
      const open = await request<Tab[]>("list_tabs");
      setTabs(open.filter((tab) => !tab.private));
      setError(undefined);
    } catch (e) {
      setError(e as Error);
    } finally {
      setIsLoading(false);
    }
  }

  useEffect(() => {
    load();
  }, []);

  async function focus(tab: Tab) {
    try {
      await request("focus_tab", { tab: tab.id });
      await closeMainWindow({ clearRootSearch: true });
    } catch (e) {
      await showToast({ style: Toast.Style.Failure, title: "Couldn't switch tab", message: (e as Error).message });
    }
  }

  async function close(tab: Tab) {
    try {
      await request("close_tab", { tab: tab.id });
      await showToast({ style: Toast.Style.Success, title: "Tab closed" });
    } catch (e) {
      await showToast({ style: Toast.Style.Failure, title: "Couldn't close tab", message: (e as Error).message });
    }
    await load();
  }

  return (
    <List isLoading={isLoading} searchBarPlaceholder="Search quill tabs">
      {error ? (
        <List.EmptyView
          icon={Icon.XMarkCircle}
          title={error instanceof NotRunningError ? "Quill isn't running" : "Couldn't reach quill"}
          description={error instanceof NotRunningError ? undefined : error.message}
        />
      ) : (
        tabs.map((tab) => (
          <List.Item
            key={tab.id}
            icon={Icon.Globe}
            title={tab.title || tab.url}
            subtitle={tab.title ? tab.url : undefined}
            keywords={[tab.url]}
            accessories={tab.active ? [{ text: "active" }] : []}
            actions={
              <ActionPanel>
                <Action title="Switch to Tab" icon={Icon.AppWindowSidebarLeft} onAction={() => focus(tab)} />
                <Action
                  title="Close Tab"
                  icon={Icon.Trash}
                  style={Action.Style.Destructive}
                  shortcut={{ modifiers: ["cmd"], key: "backspace" }}
                  onAction={() => close(tab)}
                />
              </ActionPanel>
            }
          />
        ))
      )}
    </List>
  );
}
