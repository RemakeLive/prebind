macro_rules! check {
    ($api:ident) => {
        assert_eq!($api.add(6, 9)?, 15);
        assert_eq!($api.add(u64::MAX, 2)?, u64::MAX);
        assert_eq!($api.lookup(0)?, Err(math::LookupError::Missing));
        assert_eq!($api.lookup(42)?, Ok(math::User { id: 42 }));
        assert_eq!($api.echo_u64(19)?, 19);
        assert_eq!($api.echo_string("Zoë".into())?, "Zoë");
        let entries = vec![None, Some(prebind::Uuid([6; 16]))];
        assert_eq!($api.echo_batch(entries.clone())?, entries);
        assert_eq!(
            $api.pair_names("Zoë".into(), Some("Ana".into()))?,
            ("Zoë".into(), Some("Ana".into()))
        );
        $api.noop()?;
        assert!($api
            .checked(10, 0)
            .unwrap_err()
            .to_string()
            .contains("zero divisor"));
        assert_eq!($api.checked(10, 2)?, 5);
    };
}

pub(crate) use check;
