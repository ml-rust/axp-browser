//! Pure Rust rigid transform and projection math for W3C WebXR Device API 1.0.

/// Normalized rigid-body transform matching `XRRigidTransform`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct RigidTransform {
    /// Homogeneous position `[x, y, z, w]` with `w == 1.0`.
    pub(crate) position: [f64; 4],
    /// Unit quaternion `[x, y, z, w]`.
    pub(crate) orientation: [f64; 4],
}

impl Default for RigidTransform {
    fn default() -> Self {
        Self::identity()
    }
}

impl RigidTransform {
    /// Identity transform at the origin with zero rotation.
    #[must_use]
    pub(crate) const fn identity() -> Self {
        Self {
            position: [0.0, 0.0, 0.0, 1.0],
            orientation: [0.0, 0.0, 0.0, 1.0],
        }
    }

    /// Construct a validated `RigidTransform`, normalizing `orientation`.
    ///
    /// Rejects non-unit homogeneous `position.w != 1` (when finite) and zero/non-finite
    /// orientation quaternions.
    pub(crate) fn new(position: [f64; 4], orientation: [f64; 4]) -> Result<Self, &'static str> {
        if position.iter().any(|c| !c.is_finite()) {
            return Err("XRRigidTransform position components must be finite");
        }
        if (position[3] - 1.0).abs() > 1e-6 {
            return Err("XRRigidTransform position.w must be 1");
        }
        if orientation.iter().any(|c| !c.is_finite()) {
            return Err("XRRigidTransform orientation components must be finite");
        }
        let norm_sq = orientation[0] * orientation[0]
            + orientation[1] * orientation[1]
            + orientation[2] * orientation[2]
            + orientation[3] * orientation[3];
        if norm_sq <= 0.0 || !norm_sq.is_finite() {
            return Err("XRRigidTransform orientation quaternion cannot have zero length");
        }
        let inv_norm = norm_sq.sqrt().recip();
        let q = [
            orientation[0] * inv_norm,
            orientation[1] * inv_norm,
            orientation[2] * inv_norm,
            orientation[3] * inv_norm,
        ];
        Ok(Self {
            position: [position[0], position[1], position[2], 1.0],
            orientation: q,
        })
    }

    /// Convert this transform into a column-major 4x4 `f32` matrix.
    #[must_use]
    pub(crate) fn matrix(&self) -> [f32; 16] {
        let [x, y, z, w] = self.orientation;
        let xx = x + x;
        let yy = y + y;
        let zz = z + z;
        let xxx = x * xx;
        let xyy = x * yy;
        let xzz = x * zz;
        let yyy = y * yy;
        let yzz = y * zz;
        let zzz = z * zz;
        let wxx = w * xx;
        let wyy = w * yy;
        let wzz = w * zz;

        [
            (1.0 - (yyy + zzz)) as f32,
            (xyy + wzz) as f32,
            (xzz - wyy) as f32,
            0.0,
            (xyy - wzz) as f32,
            (1.0 - (xxx + zzz)) as f32,
            (yzz + wxx) as f32,
            0.0,
            (xzz + wyy) as f32,
            (yzz - wxx) as f32,
            (1.0 - (xxx + yyy)) as f32,
            0.0,
            self.position[0] as f32,
            self.position[1] as f32,
            self.position[2] as f32,
            1.0,
        ]
    }

    /// Return the exact inverse rigid transform (`T^-1`).
    #[must_use]
    pub(crate) fn inverse(&self) -> Self {
        let [x, y, z, w] = self.orientation;
        let inv_q = [-x, -y, -z, w];
        let rotated = rotate_vec3(
            inv_q,
            [self.position[0], self.position[1], self.position[2]],
        );
        Self {
            position: [-rotated[0], -rotated[1], -rotated[2], 1.0],
            orientation: inv_q,
        }
    }

    /// Compose `self * rhs`.
    #[must_use]
    pub(crate) fn compose(&self, rhs: &Self) -> Self {
        let rotated = rotate_vec3(
            self.orientation,
            [rhs.position[0], rhs.position[1], rhs.position[2]],
        );
        let pos = [
            self.position[0] + rotated[0],
            self.position[1] + rotated[1],
            self.position[2] + rotated[2],
            1.0,
        ];
        let q = normalize_quat(quat_mul(self.orientation, rhs.orientation));
        Self {
            position: pos,
            orientation: q,
        }
    }
}

/// Multiply two `[x, y, z, w]` quaternions.
#[must_use]
pub(crate) fn quat_mul(a: [f64; 4], b: [f64; 4]) -> [f64; 4] {
    [
        a[3] * b[0] + a[0] * b[3] + a[1] * b[2] - a[2] * b[1],
        a[3] * b[1] - a[0] * b[2] + a[1] * b[3] + a[2] * b[0],
        a[3] * b[2] + a[0] * b[1] - a[1] * b[0] + a[2] * b[3],
        a[3] * b[3] - a[0] * b[0] - a[1] * b[1] - a[2] * b[2],
    ]
}

fn normalize_quat(q: [f64; 4]) -> [f64; 4] {
    let norm = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
    if norm > 0.0 && norm.is_finite() {
        [q[0] / norm, q[1] / norm, q[2] / norm, q[3] / norm]
    } else {
        [0.0, 0.0, 0.0, 1.0]
    }
}

/// Rotate a 3D vector by unit quaternion `[x, y, z, w]`.
#[must_use]
pub(crate) fn rotate_vec3(q: [f64; 4], v: [f64; 3]) -> [f64; 3] {
    let [qx, qy, qz, qw] = q;
    let [vx, vy, vz] = v;
    let tx = 2.0 * (qy * vz - qz * vy);
    let ty = 2.0 * (qz * vx - qx * vz);
    let tz = 2.0 * (qx * vy - qy * vx);
    [
        vx + qw * tx + (qy * tz - qz * ty),
        vy + qw * ty + (qz * tx - qx * tz),
        vz + qw * tz + (qx * ty - qy * tx),
    ]
}

/// Build an OpenGL/WebGL right-handed column-major perspective matrix (`z` in `[-1, 1]`).
#[must_use]
pub(crate) fn perspective_matrix(vfov_rad: f64, aspect: f64, near: f64, far: f64) -> [f32; 16] {
    let safe_vfov = if vfov_rad.is_finite() && vfov_rad > 0.0 && vfov_rad < std::f64::consts::PI {
        vfov_rad
    } else {
        std::f64::consts::FRAC_PI_2
    };
    let safe_aspect = if aspect.is_finite() && aspect > 0.0 {
        aspect
    } else {
        16.0 / 9.0
    };
    let safe_near = if near.is_finite() && near > 0.0 {
        near
    } else {
        0.1
    };
    let f = (safe_vfov * 0.5).tan().recip();
    let mut m = [0.0f32; 16];
    m[0] = (f / safe_aspect) as f32;
    m[5] = f as f32;
    m[11] = -1.0;
    if far.is_finite() && far > safe_near {
        let nf = (safe_near - far).recip();
        m[10] = ((far + safe_near) * nf) as f32;
        m[14] = (2.0 * far * safe_near * nf) as f32;
    } else {
        m[10] = -1.0;
        m[14] = (-2.0 * safe_near) as f32;
    }
    m
}
