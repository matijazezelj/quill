import { Action, ActionPanel, closeMainWindow, Form, LaunchProps, showToast, Toast } from "@raycast/api";
import { useEffect, useRef } from "react";
import { openAndFocus } from "./quill";

type Values = { url: string; newTab: boolean };

async function open(url: string, newTab: boolean) {
  if (!url.trim()) {
    await showToast({ style: Toast.Style.Failure, title: "Enter a URL or search" });
    return;
  }
  try {
    await openAndFocus(url, newTab);
    await closeMainWindow({ clearRootSearch: true });
  } catch (error) {
    await showToast({
      style: Toast.Style.Failure,
      title: "Couldn't open in quill",
      message: String((error as Error).message),
    });
  }
}

export default function Command(props: LaunchProps<{ arguments: Arguments.OpenUrl }>) {
  const fromArgument = props.arguments.url?.trim() ?? "";

  // React may run effects twice (development mode); open the URL only once.
  const opened = useRef(false);
  useEffect(() => {
    if (!fromArgument || opened.current) return;
    opened.current = true;
    open(fromArgument, true);
  }, []);

  if (fromArgument) return <Form isLoading />;

  return (
    <Form
      actions={
        <ActionPanel>
          <Action.SubmitForm<Values> title="Open in Quill" onSubmit={(v) => open(v.url, v.newTab)} />
        </ActionPanel>
      }
    >
      <Form.TextField id="url" title="URL or Search" placeholder="github.com or a search" autoFocus />
      <Form.Checkbox id="newTab" label="New tab" defaultValue={true} />
    </Form>
  );
}
