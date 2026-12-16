# nestrs-schedule-macros

Nestrust Rust source for this integration.

Inside a `#[Schedule]` implementation, `#[Cron("0 0 * * *")]` accepts
a literal, and `#[Cron(CronExpression::EVERY_SECOND, options)]` accepts an enum
when paired with a Schedule runtime that implements
`From<CronExpression> for String`. The optional second argument is a
`CronOptions` expression. Register the job owner as a singleton Nest provider
and import `ScheduleModule::forRoot(None)` to run and stop the job with the
application lifecycle.
