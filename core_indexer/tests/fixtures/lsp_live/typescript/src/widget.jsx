import { add } from "./math";

export function Widget() {
  return <span>{add(5, 6)}</span>;
}
