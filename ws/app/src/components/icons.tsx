// One line-icon set for the whole app: 16px, a 1.5 stroke, the colour of
// the text around it.

export const Icon = ({ d }: { d: string }) => (
  <svg className="icon" viewBox="0 0 16 16" width="16" height="16" aria-hidden="true">
    <path d={d} fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" />
  </svg>
);

export const I = {
  close: "M4.5 4.5l7 7M11.5 4.5l-7 7",
  chevronRight: "M6 3.5l4.5 4.5L6 12.5",
  chevronDown: "M3.5 6l4.5 4.5L12.5 6",
  chevronUp: "M3.5 10l4.5-4.5 4.5 4.5",
  chevronLeft: "M10 3.5L5.5 8l4.5 4.5",
  pencil: "M10.5 2.5l3 3-8 8h-3v-3zM9 4l3 3",
  trash: "M2.5 4.5h11M6 4.5v-2h4v2M4 4.5l.8 9h6.4l.8-9M6.8 7v4.5M9.2 7v4.5",
  download: "M8 2v8.5M4.5 7.5L8 11l3.5-3.5M2.5 13.5h11",
  play: "M5 3.2l8 4.8-8 4.8z",
  pause: "M5.5 3.5v9M10.5 3.5v9",
  undo: "M5.5 2.5l-3 3 3 3M2.5 5.5H10a3.5 3.5 0 010 7H6.5",
  redo: "M10.5 2.5l3 3-3 3M13.5 5.5H6a3.5 3.5 0 000 7h3.5",
  stop: "M4.5 4.5h7v7h-7z",
  plus: "M8 3v10M3 8h10",
  minus: "M3 8h10",
  splitRight: "M2 2.5h12v11H2zM8 2.5v11",
  splitDown: "M2 2.5h12v11H2zM2 8h12",
};
