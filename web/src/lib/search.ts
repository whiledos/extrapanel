/** Subsequence match, scored so prefix and substring hits rank first. 0 = no match. */
export function score(query: string, text: string): number {
  const q = query.toLowerCase().trim();
  if (!q) return 1;
  const s = text.toLowerCase();
  if (s.startsWith(q)) return 100 - s.length;
  const at = s.indexOf(q);
  if (at >= 0) return 60 - at;
  let i = 0;
  for (const c of s) if (c === q[i]) i++;
  return i === q.length ? 10 : 0;
}
