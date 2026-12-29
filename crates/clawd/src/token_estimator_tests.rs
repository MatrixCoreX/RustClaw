use super::*;

#[test]
fn minimax_estimate_uses_documented_cjk_ratio_with_conservative_admission() {
    let text = "测".repeat(1_600);

    let estimate =
        estimate_provider_tokens("vendor-minimax", "openai_compat", "MiniMax-M2.7", &text);

    assert_eq!(estimate.estimator, TokenEstimatorKind::MiniMaxM2);
    assert_eq!(estimate.provider_tokens, 1_000);
    assert_eq!(estimate.safety_tokens, 1_600);
    assert_eq!(estimate.char_count, 1_600);
    assert_eq!(estimate.byte_count, 4_800);
}

#[test]
fn mixed_language_estimates_are_provider_specific_and_never_zero() {
    let text = "fn main() { println!(\"你好世界持续执行\"); }";
    let minimax = estimate_provider_tokens("vendor-minimax", "openai_compat", "MiniMax-M2.7", text);
    let openai = estimate_provider_tokens("vendor-openai", "openai_compat", "gpt-5", text);

    assert!(minimax.provider_tokens < openai.provider_tokens);
    assert!(minimax.safety_tokens >= minimax.provider_tokens);
    assert!(openai.safety_tokens >= openai.provider_tokens);
    assert_eq!(estimate_generic_tokens("").safety_tokens, 0);
}

#[test]
fn unicode_estimator_does_not_split_or_underflow_multibyte_text() {
    let estimate = estimate_generic_tokens("日本語 한국어 café");

    assert_eq!(estimate.byte_count, "日本語 한국어 café".len());
    assert_eq!(estimate.char_count, "日本語 한국어 café".chars().count());
    assert!(estimate.provider_tokens > 0);
    assert!(estimate.safety_tokens >= estimate.provider_tokens);
}

#[test]
fn shared_counts_preserve_each_estimators_unicode_and_safety_bounds() {
    for text in ["", "abcd", "x😀", "abcdefg中文한국어日本語かな𠀀😀"] {
        let stats = PromptTokenStats::scan(text);
        for (name, family, expected) in [
            ("minimax", "openai_compat", TokenEstimatorKind::MiniMaxM2),
            (
                "fixture",
                "openai_compat",
                TokenEstimatorKind::OpenAiCompatible,
            ),
            (
                "fixture",
                "anthropic",
                TokenEstimatorKind::AnthropicCompatible,
            ),
            ("fixture", "other", TokenEstimatorKind::GenericUnicode),
        ] {
            let actual = stats.estimate_provider_tokens(name, family, "fixture");
            assert_eq!(actual.estimator, expected);
            let ascii = text.chars().filter(char::is_ascii).count();
            let cjk = text.chars().filter(|&ch| is_cjk_like(ch)).count();
            let other = text.chars().count() - ascii - cjk;
            let input = if expected == TokenEstimatorKind::MiniMaxM2 {
                (cjk * 5).div_ceil(8)
            } else {
                cjk
            };
            assert_eq!(actual.byte_count, text.len());
            assert_eq!(actual.char_count, text.chars().count());
            assert_eq!(actual.provider_tokens, ascii.div_ceil(4) + other + input);
            assert_eq!(actual.safety_tokens, ascii.div_ceil(3) + other + cjk);
        }
    }
}
