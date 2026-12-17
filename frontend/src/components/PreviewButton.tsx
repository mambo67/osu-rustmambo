import { useEffect, useState } from "react";
import {
  getPreviewState,
  subscribePreview,
  togglePreview,
} from "../audioPreview";

/**
 * Play/stop button for a beatmapset audio preview. Clicks never bubble, so
 * it is safe inside a clickable beatmap card.
 */
export function PreviewButton({ setId }: { setId: number }) {
  const [preview, setPreview] = useState(getPreviewState);
  useEffect(() => subscribePreview(setPreview), []);
  const playing = preview.playing && preview.setId === setId;
  return (
    <button
      type="button"
      className={`preview-btn${playing ? " playing" : ""}`}
      aria-label={playing ? "Stop audio preview" : "Play audio preview"}
      aria-pressed={playing}
      title={playing ? "Stop preview" : "Play preview"}
      onClick={(event) => {
        event.stopPropagation();
        togglePreview(setId);
      }}
    >
      {playing ? "■" : "▶"}
    </button>
  );
}
