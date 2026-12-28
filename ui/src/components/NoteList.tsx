import { useEffect, useRef, useState, type MouseEvent } from "react";
import { deleteNote, setNoteDone, type Note, type NoteId } from "../lib/api";
import { formatDate } from "../lib/format";
import { useNoteList } from "../hooks/useNoteList";
import { CheckIcon, CloseIcon, SearchIcon } from "./Icons";
import { useToast } from "./Toast";

/** The notes, newest first, loading more on scroll. The header's magnifying glass shows the search box. */
export function NoteList({ reloadKey, onOpen }: { reloadKey: number; onOpen: (id: NoteId) => void }) {
  const [searching, setSearching] = useState(false);
  const toggle = useRef<HTMLButtonElement>(null);
  const [input, setInput] = useState("");
  const [search, setSearch] = useState("");

  // Search once typing pauses.
  useEffect(() => {
    const timer = setTimeout(() => setSearch(input.trim()), 200);
    return () => clearTimeout(timer);
  }, [input]);

  const { notes, empty, sentinel, replace, remove } = useNoteList(search, reloadKey);

  // Closing the search box brings back the full list.
  const closeSearch = () => {
    setSearching(false);
    setInput("");
    setSearch("");
    toggle.current?.focus();
  };

  return (
    <>
      <header className="notes-header">
        {searching ? (
          <input
            id="search"
            type="search"
            placeholder="Search"
            aria-label="Search notes"
            autoFocus
            value={input}
            onChange={(e) => setInput(e.target.value)}
            onKeyDown={(e) => e.key === "Escape" && closeSearch()}
          />
        ) : (
          <h2>Notes</h2>
        )}
        <button
          ref={toggle}
          type="button"
          className="icon"
          aria-label={searching ? "Close search" : "Search notes"}
          onClick={searching ? closeSearch : () => setSearching(true)}
        >
          {searching ? <CloseIcon /> : <SearchIcon />}
        </button>
      </header>
      <ul className="notes">
        {notes.map((note) => (
          <NoteItem
            key={note.id}
            note={note}
            onOpen={() => onOpen(note.id)}
            onChanged={replace}
            onDeleted={() => remove(note.id)}
          />
        ))}
        {empty && <li className="empty">{search ? "No matches" : "No notes yet"}</li>}
      </ul>
      <div id="more" ref={sentinel} aria-hidden="true" />
    </>
  );
}

function NoteItem({
  note,
  onOpen,
  onChanged,
  onDeleted,
}: {
  note: Note;
  onOpen: () => void;
  onChanged: (note: Note) => void;
  onDeleted: () => void;
}) {
  const { report } = useToast();

  const toggleDone = async (e: MouseEvent) => {
    e.stopPropagation();
    try {
      onChanged(await setNoteDone(note.id, !note.done));
    } catch (err) {
      report(err);
    }
  };

  const remove = async (e: MouseEvent) => {
    e.stopPropagation();
    try {
      await deleteNote(note.id);
      onDeleted();
    } catch (err) {
      report(err);
    }
  };

  return (
    <li className={note.done ? "is-done" : undefined} onClick={onOpen}>
      <div className="body">
        <div className="text">{note.text}</div>
        <time dateTime={new Date(note.note_changed_at).toISOString()}>{formatDate(note.note_changed_at)}</time>
      </div>
      <button type="button" className="icon done" aria-label="Done" aria-pressed={note.done} onClick={toggleDone}>
        <CheckIcon />
      </button>
      <button type="button" className="icon" aria-label="Delete note" onClick={remove}>
        <CloseIcon />
      </button>
    </li>
  );
}
