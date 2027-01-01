//! What replies used, added up by chat, worker and model.
#![allow(clippy::unwrap_used)]

use ws_context::{ConvId, Conversation, ModelRef, UsageDetails};
use ws_store::{Spent, Store};

fn spend(s: &Store, conversation: Option<ConvId>, worker: &str, model: &str, cost: Option<f64>) {
    s.record_usage(&Spent {
        conversation,
        worker,
        dispatch: if worker.is_empty() { "" } else { "d1" },
        model: &ModelRef::new("openrouter", model),
        input_tokens: 100,
        output_tokens: 20,
        details: UsageDetails {
            cached_tokens: 60,
            reasoning_tokens: 5,
            cost,
            ..UsageDetails::default()
        },
    })
    .unwrap();
}

#[test]
fn usage_adds_up_and_outlives_its_chat() {
    let s = Store::open_in_memory().unwrap();
    let chat = ConvId::new();
    s.create_conversation(&Conversation {
        id: chat,
        title: "Build: shop".to_owned(),
        system_prompt: None,
        active_leaf_id: None,
        current_model: ModelRef::new("openrouter", "lead"),
        created_at: chrono::Utc::now(),
    })
    .unwrap();
    spend(&s, Some(chat), "", "lead", Some(0.25));
    spend(&s, Some(chat), "", "lead", Some(0.5));
    spend(&s, Some(chat), "tester", "cheap", None);
    // The same model without a price once: what it did say is kept, and the rest told apart.
    spend(&s, Some(chat), "tester", "cheap", Some(0.125));
    spend(&s, None, "", "lead", None);

    let lines = s.chat_usage(chat).unwrap();
    assert_eq!(lines.len(), 2);
    let (lead, tester) = (&lines[0], &lines[1]);
    assert_eq!((lead.worker.as_str(), lead.cost), ("", Some(0.75)));
    assert_eq!((lead.input_tokens, lead.cached_tokens), (200, 120));
    assert_eq!((lead.output_tokens, lead.reasoning_tokens), (40, 10));
    assert_eq!(lead.unpriced_tokens, 0);
    assert_eq!((tester.dispatch.as_str(), tester.cost), ("d1", Some(0.125)));
    assert_eq!(tester.unpriced_tokens, 120);

    let all = s.usage_since(0).unwrap();
    assert_eq!(
        all.len(),
        3,
        "the chat's two models, and the one outside it"
    );
    let outside = all.iter().find(|l| l.conversation.is_none()).unwrap();
    assert_eq!(outside.cost, None, "never a made-up zero");
    assert!(s.usage_since(i64::MAX).unwrap().is_empty());

    s.delete_conversation(chat).unwrap();
    let all = s.usage_since(0).unwrap();
    assert_eq!(all.len(), 3, "spent is spent");
    assert!(all.iter().all(|l| l.title.is_none()));
}
