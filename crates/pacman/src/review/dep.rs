//! Dependencies such as `example-lib>=2`, matched as libalpm matches them.

use std::cmp::Ordering;

use crate::vercmp::vercmp;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Less,
    LessEqual,
    Equal,
    GreaterEqual,
    Greater,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Dep<'a> {
    pub name: &'a str,
    version: Option<(Op, &'a str)>,
}

impl<'a> Dep<'a> {
    pub fn parse(text: &'a str) -> Self {
        let Some(at) = ['<', '>', '=']
            .iter()
            .find_map(|sign| text.find(*sign))
        else {
            return Self { name: text, version: None };
        };
        let (name, rest) = text.split_at(at);
        let (op, version) = [
            ("<=", Op::LessEqual),
            (">=", Op::GreaterEqual),
            ("<", Op::Less),
            (">", Op::Greater),
            ("=", Op::Equal),
        ]
        .iter()
        .find_map(|(sign, op)| Some((*op, rest.strip_prefix(sign)?)))
        .expect("the text goes on with one of the signs");
        Self { name, version: Some((op, version)) }
    }

    fn takes(&self, version: &str) -> bool {
        self.version.is_none_or(|(op, wanted)| {
            let order = vercmp(version, wanted);
            match op {
                Op::Less => order == Ordering::Less,
                Op::LessEqual => order != Ordering::Greater,
                Op::Equal => order == Ordering::Equal,
                Op::GreaterEqual => order != Ordering::Less,
                Op::Greater => order == Ordering::Greater,
            }
        })
    }

    /// Whether a package with this name, version and `provides` is what is needed.
    pub fn met_by<'b>(
        &self,
        name: &str,
        version: &str,
        provides: impl IntoIterator<Item = &'b str>,
    ) -> bool {
        self.fits(name, version) || self.provided(provides)
    }

    /// Whether the package `name` itself fits.
    pub fn fits(&self, name: &str, version: &str) -> bool {
        self.name == name && self.takes(version)
    }

    /// Whether one of `provides` fits. One without a version fits no wanted version.
    fn provided<'b>(&self, provides: impl IntoIterator<Item = &'b str>) -> bool {
        provides.into_iter().any(|text| {
            let provided = Dep::parse(text);
            provided.name == self.name
                && match provided.version {
                    Some((Op::Equal, version)) => self.takes(version),
                    _ => self.version.is_none(),
                }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_versions_and_provides() {
        let fits = |dep, name, version| Dep::parse(dep).fits(name, version);
        assert!(fits("a", "a", "1-1"));
        assert!(!fits("a", "ab", "1-1"));
        for (dep, below, same, above) in [
            ("a<2", true, false, false),
            ("a<=2", true, true, false),
            ("a=2", false, true, false),
            ("a>=2", false, true, true),
            ("a>2", false, false, true),
        ] {
            assert_eq!(fits(dep, "a", "1-1"), below, "{dep}");
            assert_eq!(fits(dep, "a", "2-1"), same, "{dep}");
            assert_eq!(fits(dep, "a", "2.1-1"), above, "{dep}");
        }
        assert!(fits("a=1:2-3", "a", "1:2-3"));
        assert!(!fits("a=1:2-3", "a", "1:2-4"));
        // libalpm looks for `<`, then for `>`, then for `=`.
        assert_eq!(Dep::parse("a>0<9").name, "a>0");
        assert_eq!(Dep::parse("a=1>0").name, "a=1");

        let provided = |dep, provides: &[&str]| Dep::parse(dep).provided(provides.iter().copied());
        assert!(provided("libx.so", &["y", "libx.so=2-64"]));
        assert!(provided("libx.so=2-64", &["libx.so=2-64"]));
        assert!(!provided("libx.so=3-64", &["libx.so=2-64"]));
        assert!(provided("x", &["x"]));
        assert!(
            !provided("x>=1", &["x"]),
            "no version is no proof"
        );
        assert!(!provided("x", &[]));
    }
}
