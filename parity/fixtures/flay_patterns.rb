case value
in [Integer => a, *rest] then a
in { name: String => name, **nil } then name
in [*, 1, *post] then post
in Foo::Bar(x:) then x
in ^value then 1
in 1.. | ..0 then 2
end
value => [a, [b, *]]
