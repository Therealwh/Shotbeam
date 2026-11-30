import { useRef, type PointerEvent } from "react";
import { invoke } from "@tauri-apps/api/core";

interface ShelfDragProps {
  id: string;
  label: string;
  disabled: boolean;
  onDraggingChange: (dragging: boolean) => void;
  onError: () => void;
}

const DRAG_THRESHOLD = 5;

export function ShelfDrag({
  id,
  label,
  disabled,
  onDraggingChange,
  onError,
}: ShelfDragProps) {
  const start = useRef<{ pointerId: number; x: number; y: number } | null>(
    null,
  );
  const dragging = useRef(false);

  if (!/\bWindows\b/.test(navigator.userAgent)) return null;

  function begin(event: PointerEvent<HTMLButtonElement>) {
    if (
      disabled ||
      dragging.current ||
      !event.isTrusted ||
      event.pointerType !== "mouse" ||
      !event.isPrimary ||
      event.button !== 0
    ) {
      return;
    }
    event.preventDefault();
    event.currentTarget.setPointerCapture(event.pointerId);
    start.current = {
      pointerId: event.pointerId,
      x: event.clientX,
      y: event.clientY,
    };
  }

  function track(event: PointerEvent<HTMLButtonElement>) {
    const origin = start.current;
    if (!event.isTrusted || origin?.pointerId !== event.pointerId) return;
    if (disabled || (event.buttons & 1) === 0) {
      start.current = null;
      return;
    }
    if (
      Math.hypot(event.clientX - origin.x, event.clientY - origin.y) <
      DRAG_THRESHOLD
    ) {
      return;
    }

    start.current = null;
    dragging.current = true;
    onDraggingChange(true);
    void invoke<void>("quick_shelf_drag", { id })
      .catch((error: unknown) => {
        if (error !== "superseded") onError();
      })
      .finally(() => {
        dragging.current = false;
        onDraggingChange(false);
      });
  }

  function reset(event: PointerEvent<HTMLButtonElement>) {
    if (start.current?.pointerId === event.pointerId) start.current = null;
  }

  return (
    <button
      className="quick-shelf__drag"
      type="button"
      title={label}
      disabled={disabled}
      draggable={false}
      onDragStart={(event) => event.preventDefault()}
      onPointerDown={begin}
      onPointerMove={track}
      onPointerUp={reset}
      onPointerCancel={reset}
      onLostPointerCapture={reset}
    >
      {label}
    </button>
  );
}
