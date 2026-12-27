"""The picture the network sees. src/ink.rs does the same steps."""

import cv2
import numpy as np

SIDE = 1024  # longer side of the picture, px


def ink(grey):
    """Grey photo (uint8) -> ink (uint8, 0 paper to 255 pen), same size."""
    h, w = grey.shape
    k = max(3, round(max(h, w) / 40)) | 1
    # The paper: closing removes strokes thinner than k, the mean smooths what is left.
    paper = cv2.morphologyEx(
        cv2.blur(grey, (3, 3), borderType=cv2.BORDER_REPLICATE),
        cv2.MORPH_CLOSE,
        np.ones((k, k), np.uint8),
        borderType=cv2.BORDER_REPLICATE,
    )
    paper = cv2.blur(paper, (k, k), borderType=cv2.BORDER_REPLICATE)
    # Darkness relative to the paper: a shadow cancels out.
    dark = 1 - grey.astype(np.float32) / np.maximum(paper, 8)
    low = np.median(dark)
    high = max(np.percentile(dark, 99), low + 0.08)
    return (np.clip((dark - low) / (high - low), 0, 1) * 255 + 0.5).astype(np.uint8)
