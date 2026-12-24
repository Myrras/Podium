/**
 * The map: one transformed world layer with the rooms at their world rects.
 * The camera lives in floorStore and only touches the layer's style, never React state.
 */

import { useCallback, useEffect, useRef } from "react";
import type { FocusEvent, KeyboardEvent, PointerEvent } from "react";

import type { ProjectId } from "../../ipc/types";

import { jumpTo } from "../../lib/floor/camera";
import { FAR_Z, GRID, zoomAt } from "../../lib/floor/geometry";
import { useFloorData, useRooms } from "../../lib/floor/rooms";
import type { Camera } from "../../lib/floor/types";
import { useKeepFocus } from "../../lib/useKeepFocus";
import { useFloorStore } from "../../state/floorStore";
import { useLayoutStore } from "../../state/layoutStore";
import { Room } from "./Room";
import styles from "./FloorMap.module.css";

const NO_PAN =
  'button, [role="button"], a, input, textarea, select, [data-no-pan]';
const PAN_THRESHOLD = 4;

export function FloorMap() {
  useFloorData();
  const rooms = useRooms();
  const viewportRef = useRef<HTMLDivElement | null>(null);
  const setViewportEl = useCallback((el: HTMLDivElement | null) => {
    viewportRef.current = el;
  }, []);
  // A removed desk would drop the focus on <body>, where the map's Esc is dead.
  const [surfaceRef] = useKeepFocus(setViewportEl);
  const layerRef = useRef<HTMLDivElement>(null);
  const pan = useRef<{
    id: number;
    x: number;
    y: number;
    from: Camera;
    moving: boolean;
  } | null>(null);

  // Camera → layer transform, grid offset and far flag, outside React.
  useEffect(() => {
    const viewport = viewportRef.current!;
    const layer = layerRef.current!;
    const apply = ({ camera: { x, y, z }, animate }: typeof prev) => {
      layer.style.transform = `translate(${x}px, ${y}px) scale(${z})`;
      layer.style.setProperty("--z", String(z));
      layer.toggleAttribute("data-animate", animate);
      viewport.style.setProperty("--gx", `${x}px`);
      viewport.style.setProperty("--gy", `${y}px`);
      viewport.style.setProperty("--gs", `${GRID * z}px`);
      viewport.toggleAttribute("data-far", z < FAR_Z);
    };
    const prev = useFloorStore.getState();
    apply(prev);
    return useFloorStore.subscribe((s, p) => {
      if (s.camera !== p.camera || s.animate !== p.animate) apply(s);
    });
  }, []);

  // React's onWheel is passive, so preventDefault needs a native listener.
  useEffect(() => {
    const el = viewportRef.current!;
    const onWheel = (e: WheelEvent) => {
      if (!e.ctrlKey && !e.metaKey) return;
      e.preventDefault();
      const { camera, setCamera } = useFloorStore.getState();
      const box = el.getBoundingClientRect();
      const unit =
        e.deltaMode === WheelEvent.DOM_DELTA_LINE
          ? 16 // px per line
          : e.deltaMode === WheelEvent.DOM_DELTA_PAGE
            ? box.height
            : 1;
      // A mouse notch is ~100px against a pinch's 1-10: capped to one modest step.
      const delta = Math.max(-20, Math.min(20, e.deltaY * unit));
      setCamera(
        zoomAt(
          camera,
          e.clientX - box.left,
          e.clientY - box.top,
          Math.exp(-delta * 0.01),
        ),
      );
    };
    el.addEventListener("wheel", onWheel, { passive: false });
    return () => el.removeEventListener("wheel", onWheel);
  }, []);

  useEffect(() => {
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(([entry]) => {
      const { width: w, height: h } = entry.contentRect;
      const { viewport: was, focus, setViewport } = useFloorStore.getState();
      if (w === was.w && h === was.h) return;
      setViewport({ w, h });
      if (!w || !h) return;
      if (was.w && was.h && focus) jumpTo(focus);
    });
    observer.observe(viewportRef.current!);
    return () => observer.disconnect();
  }, []);

  // Fit all once per Floor visit (the flag survives a remount), as soon as the viewport and rooms are known, unless the camera moved first.
  // `moved`, not camera identity: StrictMode's simulated unmount runs Floor's reset, which replaces the camera.
  const hasViewport = useFloorStore(
    (s) => s.viewport.w > 0 && s.viewport.h > 0,
  );
  // Projects are restored one by one: refit while "all" is still framed. A ref, so a remount alone does not.
  const roomCount = useRef(rooms.length);
  useEffect(() => {
    const changed = roomCount.current !== rooms.length;
    roomCount.current = rooms.length;
    if (!hasViewport || rooms.length === 0) return;
    const { fitted, moved, focus } = useFloorStore.getState();
    if (!fitted) {
      useFloorStore.setState({ fitted: true });
      if (!moved) jumpTo("all");
    } else if (changed && focus === "all") jumpTo("all");
  }, [hasViewport, rooms.length]);

  const onPointerDown = (e: PointerEvent<HTMLDivElement>) => {
    const target = e.target as Element;
    // A portalled right-click menu bubbles here through React, not the DOM.
    if (!e.currentTarget.contains(target)) return;
    if (e.button !== 0 || target.closest(NO_PAN)) return;
    pan.current = {
      id: e.pointerId,
      x: e.clientX,
      y: e.clientY,
      from: useFloorStore.getState().camera,
      moving: false,
    };
  };

  const onPointerMove = (e: PointerEvent<HTMLDivElement>) => {
    const p = pan.current;
    if (!p || p.id !== e.pointerId) return;
    // Released outside the viewport before capture: no pointerup reached us.
    if (e.buttons === 0) {
      pan.current = null;
      return;
    }
    const dx = e.clientX - p.x;
    const dy = e.clientY - p.y;
    if (!p.moving) {
      if (Math.hypot(dx, dy) < PAN_THRESHOLD) return;
      p.moving = true;
      // Capture only once panning, so a plain click still reaches its target.
      e.currentTarget.setPointerCapture?.(e.pointerId);
    }
    useFloorStore
      .getState()
      .setCamera({ x: p.from.x + dx, y: p.from.y + dy, z: p.from.z });
  };

  const onPointerEnd = (e: PointerEvent<HTMLDivElement>) => {
    const p = pan.current;
    if (!p || p.id !== e.pointerId) return;
    pan.current = null;
    e.currentTarget.releasePointerCapture?.(e.pointerId);
    if (!p.moving && e.type === "pointerup")
      useFloorStore.getState().closePopover();
  };

  // The map is clipped, not scrollable: a Tab to a desk out of view moves the camera there.
  const onFocus = (e: FocusEvent<HTMLDivElement>) => {
    const viewport = e.currentTarget;
    const target: Element = e.target;
    if (target === viewport || !viewport.contains(target)) return;
    if (!target.matches(":focus-visible")) return;
    const r = target.getBoundingClientRect();
    const v = viewport.getBoundingClientRect();
    if (
      r.left >= v.left &&
      r.top >= v.top &&
      r.right <= v.right &&
      r.bottom <= v.bottom
    )
      return;
    const room = target.closest("[data-room]")?.getAttribute("data-room");
    if (room) jumpTo(room as ProjectId);
  };

  const onKeyDown = (e: KeyboardEvent) => {
    const { popover, terminalId } = useFloorStore.getState();
    const board = useLayoutStore.getState().openBoard;
    if (e.key === "Escape" && !popover && !terminalId && !board) jumpTo("all");
  };

  return (
    <div
      ref={surfaceRef}
      data-floor-map
      className={styles.viewport}
      role="region"
      aria-label="Floor map"
      tabIndex={-1}
      data-popover-keep
      onPointerDown={onPointerDown}
      onPointerMove={onPointerMove}
      onPointerUp={onPointerEnd}
      onPointerCancel={onPointerEnd}
      onKeyDown={onKeyDown}
      onFocus={onFocus}
    >
      <div ref={layerRef} className={styles.layer}>
        {rooms.map((room) => (
          <Room key={room.project.id} room={room} />
        ))}
      </div>
    </div>
  );
}
