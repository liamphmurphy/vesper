//! `recipe`: ingredients that scale with the servings, steps with timers, and nutrition per
//! serving.

use serde_json::Value;

use super::json::{self, Object};
use crate::rich_blocks::RbError;

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbRecipe {
    pub title: Option<String>,
    pub servings: Option<i64>,
    pub prep_minutes: Option<i64>,
    pub cook_minutes: Option<i64>,
    pub tags: Vec<String>,
    pub ingredients: Vec<RbRecipeIngredient>,
    pub steps: Vec<RbRecipeStep>,
    /// In the usual label order: calories, protein, carbs, fat, …, then the rest alphabetically.
    pub nutrition: Vec<RbRecipeNutrient>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbRecipeIngredient {
    pub item: String,
    /// Scaled with the servings; None for "salt, to taste".
    pub quantity: Option<f64>,
    pub unit: Option<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbRecipeStep {
    pub text: String,
    pub minutes: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbRecipeNutrient {
    pub name: String,
    pub value: String,
}

#[uniffi::export]
pub fn parse_rb_recipe(source: String) -> Result<RbRecipe, RbError> {
    let obj = json::object(&source, "recipe")?;
    let list = |key: &str| -> &[Value] {
        obj.get(key)
            .and_then(Value::as_array)
            .map_or(&[], Vec::as_slice)
    };
    if list("ingredients").is_empty() {
        return Err(RbError::invalid(
            "A recipe block needs an ingredients list.",
        ));
    }
    if list("steps").is_empty() {
        return Err(RbError::invalid("A recipe block needs a steps list."));
    }
    let ingredients: Vec<_> = list("ingredients").iter().filter_map(ingredient).collect();
    if ingredients.is_empty() {
        return Err(RbError::invalid(
            "None of this recipe block's ingredients has an item.",
        ));
    }
    let steps: Vec<_> = list("steps").iter().filter_map(step).collect();
    if steps.is_empty() {
        return Err(RbError::invalid(
            "None of this recipe block's steps has text.",
        ));
    }
    let positive = |key: &str| json::int(&obj, &[key]).filter(|n| *n > 0);
    Ok(RbRecipe {
        title: json::string(&obj, &["title"]),
        servings: positive("servings"),
        prep_minutes: positive("prepMinutes"),
        cook_minutes: positive("cookMinutes"),
        tags: json::labels(&obj, "tags"),
        ingredients,
        steps,
        nutrition: obj
            .get("nutrition")
            .and_then(Value::as_object)
            .map(nutrition)
            .unwrap_or_default(),
    })
}

fn ingredient(entry: &Value) -> Option<RbRecipeIngredient> {
    if let Some(item) = json::trimmed_string(entry) {
        return Some(RbRecipeIngredient {
            item,
            quantity: None,
            unit: None,
        });
    }
    let o = entry.as_object()?;
    let item = json::string(o, &["item", "name"])?;
    let mut unit = json::string(o, &["unit"]);
    let mut quantity = json::number(o, &["quantity", "amount"]);
    if quantity.is_none()
        && let Some(written) = json::string(o, &["quantity", "amount"])
    {
        // "1 1/2" scales; "a pinch" stays as written beside the unit.
        quantity = parse_quantity(&written);
        if quantity.is_none() {
            unit = Some(match unit {
                Some(u) => format!("{written} {u}"),
                None => written,
            });
        }
    }
    Some(RbRecipeIngredient {
        item,
        quantity: quantity.filter(|q| *q > 0.0),
        unit,
    })
}

/// "1/2", "1 1/2" or "1.5" as a number.
fn parse_quantity(text: &str) -> Option<f64> {
    let parts: Vec<&str> = json::trim_spaces(text)
        .split(' ')
        .filter(|p| !p.is_empty())
        .collect();
    if !(1..=2).contains(&parts.len()) {
        return None;
    }
    let mut total = 0.0;
    for part in parts {
        let fraction: Vec<&str> = part.split('/').filter(|p| !p.is_empty()).collect();
        let ratio = match fraction[..] {
            [n, d] => match (json::double(n), json::double(d)) {
                (Some(n), Some(d)) if d != 0.0 => Some(n / d),
                _ => None,
            },
            _ => None,
        };
        total += ratio.or_else(|| json::double(part))?;
    }
    Some(total)
}

fn step(entry: &Value) -> Option<RbRecipeStep> {
    if let Some(text) = json::trimmed_string(entry) {
        return Some(RbRecipeStep {
            text,
            minutes: None,
        });
    }
    let o = entry.as_object()?;
    Some(RbRecipeStep {
        text: json::string(o, &["text"])?,
        minutes: json::number(o, &["minutes"]).filter(|m| *m > 0.0),
    })
}

/// Nutrition keys in the usual label order, anything else alphabetically after.
fn nutrition(obj: &Object) -> Vec<RbRecipeNutrient> {
    const ORDER: [&str; 10] = [
        "calories",
        "kcal",
        "protein",
        "carbs",
        "carbohydrates",
        "fat",
        "saturatedfat",
        "fiber",
        "sugar",
        "sodium",
    ];
    let rank = |key: &str| {
        let letters: String = key
            .to_lowercase()
            .chars()
            .filter(|c| c.is_alphabetic())
            .collect();
        ORDER
            .iter()
            .position(|o| *o == letters)
            .unwrap_or(ORDER.len())
    };
    let mut keys: Vec<&String> = obj.keys().collect();
    // The raw key last breaks ties between keys that differ only in case, which Swift left to
    // dictionary order.
    keys.sort_by_cached_key(|k| (rank(k), k.to_lowercase(), (*k).clone()));
    keys.into_iter()
        .filter_map(|key| {
            let value = json::text(obj, &[key])?;
            let mut chars = key.chars();
            let name = match chars.next() {
                Some(first) => first.to_uppercase().chain(chars).collect(),
                None => String::new(),
            };
            Some(RbRecipeNutrient { name, value })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXAMPLE: &str = r#"{"title":"Weeknight chickpea curry","servings":4,"prepMinutes":10,"cookMinutes":25,"tags":["vegetarian","one pot"],"ingredients":[{"item":"chickpeas, drained","quantity":2,"unit":"cans"},{"item":"coconut milk","quantity":400,"unit":"ml"},{"item":"onion, diced","quantity":1},{"item":"curry powder","quantity":1.5,"unit":"tbsp"},{"item":"salt","unit":"to taste"}],"steps":[{"text":"Soften the onion in oil.","minutes":5},{"text":"Stir in the curry powder for a minute."},{"text":"Add chickpeas and coconut milk; simmer until thick.","minutes":15}],"nutrition":{"calories":420,"protein":"14 g"}}"#;

    fn recipe(code: &str) -> Result<RbRecipe, String> {
        parse_rb_recipe(code.into()).map_err(|e| e.to_string())
    }

    fn ingredient(item: &str, quantity: Option<f64>, unit: Option<&str>) -> RbRecipeIngredient {
        RbRecipeIngredient {
            item: item.into(),
            quantity,
            unit: unit.map(Into::into),
        }
    }

    #[test]
    fn parses_the_playbook_example() {
        let spec = recipe(EXAMPLE).unwrap();
        assert_eq!(spec.title.as_deref(), Some("Weeknight chickpea curry"));
        assert_eq!(spec.servings, Some(4));
        assert_eq!((spec.prep_minutes, spec.cook_minutes), (Some(10), Some(25)));
        assert_eq!(spec.tags, ["vegetarian", "one pot"]);
        assert_eq!(
            spec.steps.iter().map(|s| s.minutes).collect::<Vec<_>>(),
            [Some(5.0), None, Some(15.0)]
        );
        assert_eq!(
            spec.ingredients,
            [
                ingredient("chickpeas, drained", Some(2.0), Some("cans")),
                ingredient("coconut milk", Some(400.0), Some("ml")),
                ingredient("onion, diced", Some(1.0), None),
                ingredient("curry powder", Some(1.5), Some("tbsp")),
                ingredient("salt", None, Some("to taste")),
            ]
        );
        let nutrition: Vec<_> = spec
            .nutrition
            .iter()
            .map(|n| format!("{} {}", n.name, n.value))
            .collect();
        assert_eq!(nutrition, ["Calories 420", "Protein 14 g"]);
    }

    #[test]
    fn errors_and_lenience() {
        assert_eq!(
            recipe(r#"{"steps":["Cook"]}"#).unwrap_err(),
            "A recipe block needs an ingredients list."
        );
        assert_eq!(
            recipe(r#"{"ingredients":["Rice"]}"#).unwrap_err(),
            "A recipe block needs a steps list."
        );
        assert_eq!(
            recipe(r#"{"ingredients":[{"quantity":2}],"steps":["Mix."]}"#).unwrap_err(),
            "None of this recipe block's ingredients has an item."
        );
        assert_eq!(
            recipe(r#"{"ingredients":["Rice"],"steps":[{"minutes":3}]}"#).unwrap_err(),
            "None of this recipe block's steps has text."
        );
        let spec = recipe(
            r#"{"ingredients":[{"item":"flour","quantity":"1/2","unit":"cup"},{"item":"pepper","quantity":"a pinch"},{"quantity":2},{"name":"egg","amount":-1}],"steps":["Mix."]}"#,
        )
        .unwrap();
        assert_eq!(
            spec.ingredients,
            [
                ingredient("flour", Some(0.5), Some("cup")),
                ingredient("pepper", None, Some("a pinch")),
                ingredient("egg", None, None),
            ]
        );
        assert_eq!(spec.servings, None);

        let pinch = recipe(
            r#"{"servings":4,"tags":["vegetarian","Quick","vegetarian"],"ingredients":[{"item":"cayenne","quantity":0.125,"unit":"tsp"}],"steps":["Mix."]}"#,
        )
        .unwrap();
        assert_eq!(pinch.tags, ["vegetarian", "Quick"]);
        assert_eq!(pinch.ingredients[0].quantity, Some(0.125));
    }

    #[test]
    fn reads_written_quantities() {
        assert_eq!(parse_quantity("1 1/2"), Some(1.5));
        assert_eq!(parse_quantity(" 3/4 "), Some(0.75));
        assert_eq!(parse_quantity("1.5"), Some(1.5));
        assert_eq!(parse_quantity("1/0"), None);
        assert_eq!(parse_quantity("1 2 3"), None);
        assert_eq!(parse_quantity("a pinch"), None);
    }

    #[test]
    fn orders_nutrition_like_a_label() {
        let spec = recipe(
            r#"{"ingredients":["Rice"],"steps":["Cook"],"nutrition":{"zinc":"1 mg","Sodium":"300 mg","fat":"5 g","Saturated fat":"1 g","kcal":200,"iron":"","Carbs":12.25,"bad":null}}"#,
        )
        .unwrap();
        let names: Vec<_> = spec.nutrition.iter().map(|n| n.name.as_str()).collect();
        assert_eq!(
            names,
            ["Kcal", "Carbs", "Fat", "Saturated fat", "Sodium", "Zinc"]
        );
        assert_eq!(spec.nutrition[1].value, "12.25");
    }
}
