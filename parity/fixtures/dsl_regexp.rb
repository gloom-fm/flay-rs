get /a\/b/ do
  x
end
get %r{c/d} do
  y
end
get(/é\//) do
  z
end
class A
  get %r{e/f}i do
    w
  end
end
