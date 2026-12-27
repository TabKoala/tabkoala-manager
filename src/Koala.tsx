/** The koala from tabkoala.com. It sleeps while no browser runs. */
export function Koala({ awake }: { awake: boolean }) {
  return (
    <svg className="koala" viewBox="0 0 80 66" aria-hidden="true">
      <circle cx="16" cy="20" r="13" fill="#7d8f8a" />
      <circle cx="64" cy="20" r="13" fill="#7d8f8a" />
      <circle cx="16" cy="21" r="7" fill="#f0b8b0" />
      <circle cx="64" cy="21" r="7" fill="#f0b8b0" />
      <ellipse cx="40" cy="33" rx="27" ry="25" fill="#93a5a0" />
      {awake ? (
        <>
          <circle cx="29" cy="30" r="3.2" fill="#14231d" />
          <circle cx="51" cy="30" r="3.2" fill="#14231d" />
        </>
      ) : (
        <path d="M25 30q4 3.5 8 0M47 30q4 3.5 8 0" fill="none" stroke="#14231d" strokeWidth="2.2" strokeLinecap="round" />
      )}
      <ellipse cx="40" cy="37" rx="6.5" ry="9" fill="#14231d" />
      <ellipse cx="25" cy="58" rx="7" ry="6" fill="#7d8f8a" />
      <ellipse cx="55" cy="58" rx="7" ry="6" fill="#7d8f8a" />
    </svg>
  );
}
