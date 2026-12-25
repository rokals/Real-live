/// Fenêtre glissante de mesures, de taille fixe.
#[derive(Clone, Debug)]
pub struct Rolling {
    values: Vec<f32>,
    capacity: usize,
    next: usize,
}

impl Rolling {
    pub fn new(capacity: usize) -> Self {
        Self { values: Vec::with_capacity(capacity), capacity, next: 0 }
    }

    pub fn push(&mut self, v: f32) {
        if self.values.len() < self.capacity {
            self.values.push(v);
        } else {
            self.values[self.next] = v;
            self.next = (self.next + 1) % self.capacity;
        }
    }

    pub fn mean(&self) -> f32 {
        if self.values.is_empty() {
            return 0.0;
        }
        self.values.iter().sum::<f32>() / self.values.len() as f32
    }

    pub fn max(&self) -> f32 {
        self.values.iter().copied().fold(0.0, f32::max)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_slides() {
        let mut r = Rolling::new(3);
        for v in [100.0, 1.0, 2.0, 3.0] {
            r.push(v);
        }
        assert_eq!((r.mean(), r.max()), (2.0, 3.0));
    }
}
