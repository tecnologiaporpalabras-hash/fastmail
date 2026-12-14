//! Consumo y coste. Las tarifas son las publicadas por DeepSeek (diciembre de 2026, en USD por
//! millon de tokens, horario normal; fuera de punta cuestan la mitad). Se estima con la tarifa
//! normal para no quedarse corto con el presupuesto.

use serde::{Deserialize, Serialize};

use super::provider::Usage;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Price {
    pub cache_hit: f64,
    pub cache_miss: f64,
    pub output: f64,
}

/// `None`: no sabemos lo que cuesta (otro proveedor o un modelo nuevo). Los locales cuestan 0.
pub fn price_for(model: &str, local: bool) -> Option<Price> {
    if local {
        return Some(Price { cache_hit: 0.0, cache_miss: 0.0, output: 0.0 });
    }
    let model = model.to_ascii_lowercase();
    if model.contains("pro") && model.starts_with("deepseek") {
        Some(Price { cache_hit: 0.044, cache_miss: 1.32, output: 3.96 })
    } else if model.starts_with("deepseek") {
        // deepseek-flash y los nombres retirados que DeepSeek redirige a Flash.
        Some(Price { cache_hit: 0.006, cache_miss: 0.30, output: 1.20 })
    } else {
        None
    }
}

pub fn cost_usd(usage: &Usage, price: Price) -> f64 {
    let hit = usage.cached_tokens.min(usage.prompt_tokens) as f64;
    let miss = usage.prompt_tokens.saturating_sub(usage.cached_tokens) as f64;
    (hit * price.cache_hit + miss * price.cache_miss + usage.completion_tokens as f64 * price.output) / 1_000_000.0
}

/// Lo gastado en el mes en curso. Se guarda en `ai-usage.json`; al cambiar de mes empieza de cero.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MonthlyUsage {
    /// `AAAA-MM`.
    pub month: String,
    pub requests: u64,
    pub prompt_tokens: u64,
    pub cached_tokens: u64,
    pub completion_tokens: u64,
    pub cost_usd: f64,
    /// Peticiones cuyo coste no se pudo calcular.
    pub unpriced_requests: u64,
}

impl MonthlyUsage {
    pub fn for_month(self, month: &str) -> Self {
        if self.month == month { self } else { Self { month: month.to_string(), ..Self::default() } }
    }

    pub fn record(&mut self, usage: &Usage, cost: Option<f64>) {
        self.requests += 1;
        self.prompt_tokens += usage.prompt_tokens;
        self.cached_tokens += usage.cached_tokens;
        self.completion_tokens += usage.completion_tokens;
        match cost {
            Some(cost) => self.cost_usd += cost,
            None => self.unpriced_requests += 1,
        }
    }

    pub fn summary(&self) -> String {
        if self.requests == 0 {
            return "Sin consumo este mes.".into();
        }
        let mut text = format!(
            "Este mes: {} peticiones, {} tokens de entrada ({} de caché) y {} de salida. Coste estimado: {:.4} USD.",
            self.requests, self.prompt_tokens, self.cached_tokens, self.completion_tokens, self.cost_usd
        );
        if self.unpriced_requests > 0 {
            text.push_str(&format!(" {} sin tarifa conocida.", self.unpriced_requests));
        }
        text
    }
}

/// El presupuesto se comprueba en codigo antes de cada peticion remota; 0 es sin limite.
pub fn over_budget(usage: &MonthlyUsage, budget_usd: f64) -> bool {
    budget_usd > 0.0 && usage.cost_usd >= budget_usd
}

pub fn current_month() -> String {
    chrono::Local::now().format("%Y-%m").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_hits_are_cheaper() {
        let price = price_for("deepseek-flash", false).unwrap();
        let cold = cost_usd(&Usage { prompt_tokens: 1_000_000, cached_tokens: 0, completion_tokens: 0 }, price);
        let warm = cost_usd(&Usage { prompt_tokens: 1_000_000, cached_tokens: 1_000_000, completion_tokens: 0 }, price);
        assert!((cold - 0.30).abs() < 1e-9);
        assert!((warm - 0.006).abs() < 1e-9);
    }

    #[test]
    fn local_models_are_free_and_unknown_ones_are_flagged() {
        assert_eq!(price_for("qwen3:0.6b", true).map(|price| price.output), Some(0.0));
        assert_eq!(price_for("gpt-x", false), None);
        assert!(price_for("deepseek-v4-pro", false).unwrap().output > price_for("deepseek-flash", false).unwrap().output);
    }

    #[test]
    fn new_month_starts_from_zero_and_budget_blocks() {
        let mut usage = MonthlyUsage::default().for_month("2026-12");
        usage.record(&Usage { prompt_tokens: 10, cached_tokens: 0, completion_tokens: 5 }, Some(1.5));
        assert!(over_budget(&usage, 1.0));
        assert!(!over_budget(&usage, 0.0));
        assert_eq!(usage.clone().for_month("2027-01").requests, 0);
        assert_eq!(usage.for_month("2026-12").requests, 1);
    }
}
