import React from "react";

type Props = { label: string; count?: number };

export function Badge({ label, count = 0 }: Props) {
  return (
    <span className="badge">
      {label} {count > 0 && <b>{count}</b>}
    </span>
  );
}
