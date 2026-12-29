import { useCallback, useEffect, useRef, useState } from "react";
import { listNotes, onNotesChanged, type Note, type NoteId } from "../lib/api";
import { useToast } from "../components/Toast";

const PAGE_SIZE = 30;

/**
 * The notes matching `search`, loaded a page at a time as the `sentinel`
 * element (placed after the list) scrolls into view. Changing `search` or
 * `reloadKey` starts again from the first page, as does a note arriving from
 * the watch or the other device.
 */
export function useNoteList(search: string, reloadKey: number) {
  const { report } = useToast();
  const [notes, setNotes] = useState<Note[]>([]);
  const [loaded, setLoaded] = useState(false);
  const sentinel = useRef<HTMLDivElement>(null);

  // Bookkeeping that must not trigger renders.
  const state = useRef({
    offset: 0,
    total: 0,
    loading: false,
    sentinelVisible: false,
    /** Bumped on every reload, so late pages of an old query are dropped. */
    generation: 0,
  });

  const loadMore = useCallback(async () => {
    const s = state.current;
    if (s.loading || (s.offset > 0 && s.offset >= s.total)) return;
    s.loading = true;
    const generation = s.generation;
    const first = s.offset === 0;
    try {
      const page = await listNotes(search, s.offset, PAGE_SIZE);
      if (generation !== s.generation) return;
      setNotes((prev) => (first ? page.notes : [...prev, ...page.notes]));
      setLoaded(true);
      s.offset += page.notes.length;
      s.total = page.total;
    } catch (err) {
      report(err);
    } finally {
      if (generation === s.generation) s.loading = false;
    }
    // Keep filling while the sentinel is still on screen.
    if (generation === s.generation && s.offset < s.total && s.sentinelVisible) loadMore();
  }, [search, report]);

  const reload = useCallback(() => {
    const s = state.current;
    s.generation++;
    s.loading = false;
    s.offset = 0;
    s.total = 0;
    loadMore();
  }, [loadMore]);

  // Start over when the query changes.
  useEffect(reload, [reload, reloadKey]);

  useEffect(() => onNotesChanged(reload), [reload]);

  // Load the next page when the sentinel scrolls into view.
  const loadMoreRef = useRef(loadMore);
  loadMoreRef.current = loadMore;
  useEffect(() => {
    if (!sentinel.current) return;
    const observer = new IntersectionObserver(([entry]) => {
      state.current.sentinelVisible = entry.isIntersecting;
      if (entry.isIntersecting) loadMoreRef.current();
    });
    observer.observe(sentinel.current);
    return () => observer.disconnect();
  }, []);

  const replace = useCallback((note: Note) => {
    setNotes((prev) => prev.map((n) => (n.id === note.id ? note : n)));
  }, []);

  const remove = useCallback((id: NoteId) => {
    setNotes((prev) => prev.filter((n) => n.id !== id));
    state.current.offset--;
    state.current.total--;
  }, []);

  return { notes, empty: loaded && notes.length === 0, sentinel, replace, remove };
}
