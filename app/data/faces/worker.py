"""Local Snapx face detection worker. Reads one JSON request per line."""
import json
import sys
from pathlib import Path

import cv2
import numpy as np


def main():
    model_dir = Path(__file__).resolve().parent
    cv2.setNumThreads(4)
    cv2.ocl.setUseOpenCL(False)
    detector = cv2.FaceDetectorYN.create(
        str(model_dir / "face_detection_yunet_2023mar.onnx"), "", (320, 320),
        0.8, 0.3, 5000, cv2.dnn.DNN_BACKEND_OPENCV, cv2.dnn.DNN_TARGET_CPU,
    )
    recognizer = cv2.FaceRecognizerSF.create(
        str(model_dir / "face_recognition_sface_2021dec.onnx"), "",
        cv2.dnn.DNN_BACKEND_OPENCV, cv2.dnn.DNN_TARGET_CPU,
    )
    print('{"ready":true}', flush=True)
    for line in sys.stdin:
        try:
            request = json.loads(line)
            image = cv2.imread(request["path"])
            if image is None:
                raise ValueError("Image could not be decoded")
            height, width = image.shape[:2]
            if max(width, height) > 1600:
                scale = 1600 / max(width, height)
                image = cv2.resize(image, (max(1, round(width * scale)), max(1, round(height * scale))),
                                   interpolation=cv2.INTER_AREA)
            height, width = image.shape[:2]
            hits = []
            if min(width, height) >= request["min_face"]:
                detector.setInputSize((width, height))
                detector.setScoreThreshold(request["confidence"])
                _, faces = detector.detect(image)
                if faces is not None:
                    for face in faces:
                        if min(face[2:4]) < request["min_face"]:
                            continue
                        crop = recognizer.alignCrop(image, face)
                        feature = recognizer.feature(crop).ravel()
                        norm = np.linalg.norm(feature)
                        if not np.isfinite(norm) or norm <= 0:
                            continue
                        x, y, w, h = map(float, face[:4])
                        hits.append({"box": [x / width, y / height, w / width, h / height],
                                     "score": float(face[-1]), "vector": (feature / norm).tolist()})
            response = {"faces": hits}
        except (ValueError, OSError, KeyError, TypeError, cv2.error) as error:
            response = {"error": str(error)}
        print(json.dumps(response, allow_nan=False, separators=(",", ":")), flush=True)


if __name__ == "__main__":
    main()
