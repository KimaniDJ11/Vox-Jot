import { useLayoutEffect, useState } from "react";
import { ReaderDocumentSession } from "./ReaderDocumentSession";
import { readerSessionBridge } from "./readerCommands";

export function useReaderDocumentSession() {
  const [session] = useState(
    () => new ReaderDocumentSession(readerSessionBridge),
  );
  // This controller belongs to one component. Project its immutable snapshots
  // through React state so document activation and restored view settings commit
  // in the same batch; an external-store sync update could commit the document
  // first and persist the previous book's settings into it.
  const [snapshot, setSnapshot] = useState(session.getSnapshot);
  useLayoutEffect(() => {
    const unsubscribe = session.subscribe(() =>
      setSnapshot(session.getSnapshot()),
    );
    setSnapshot(session.getSnapshot());
    return () => {
      unsubscribe();
      session.clear();
    };
  }, [session]);
  return { session, ...snapshot };
}
