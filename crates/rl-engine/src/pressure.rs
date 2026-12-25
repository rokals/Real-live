/// Protège l'antenne : quand le moteur manque de temps, l'interface est
/// redessinée moins souvent, car elle partage la carte graphique avec lui.
///
/// Appelé une fois par seconde. Le retour à la normale est prudent, et de plus
/// en plus après chaque rechute, pour ne pas osciller.
#[derive(Debug)]
pub struct Pressure {
    divider: u64,
    calm: u32,
    patience: u32,
}

const MAX_DIVIDER: u64 = 8;
const MAX_PATIENCE: u32 = 300;

impl Default for Pressure {
    fn default() -> Self {
        Self { divider: 1, calm: 0, patience: 10 }
    }
}

impl Pressure {
    /// `load` : part du temps d'image utilisée par le moteur ; `dropped` :
    /// images perdues pendant la seconde écoulée.
    pub fn update(&mut self, load: f32, dropped: u64) {
        if load > 0.5 || dropped > 1 {
            self.calm = 0;
            if self.divider < MAX_DIVIDER {
                self.divider *= 2;
                self.patience = (self.patience * 2).min(MAX_PATIENCE);
            }
        } else if self.divider > 1 && load < 0.35 {
            self.calm += 1;
            if self.calm >= self.patience {
                self.calm = 0;
                self.divider /= 2;
            }
        }
    }

    /// L'interface est redessinée une image sur `divider`.
    pub fn divider(&self) -> u64 {
        self.divider
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backs_off_quickly_and_recovers_carefully() {
        let mut p = Pressure::default();
        p.update(0.1, 0);
        assert_eq!(p.divider(), 1);
        p.update(0.9, 0);
        p.update(0.1, 5);
        assert_eq!(p.divider(), 4);
        for _ in 0..39 {
            p.update(0.1, 0);
        }
        assert_eq!(p.divider(), 4);
        p.update(0.1, 0);
        assert_eq!(p.divider(), 2);
        for _ in 0..20 {
            p.update(1.0, 9);
        }
        assert_eq!(p.divider(), MAX_DIVIDER);
    }
}
