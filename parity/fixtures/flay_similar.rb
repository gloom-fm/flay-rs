class B
  def one(items)
    items.select { |item| item.valid? && item.size > 3 }.map(&:name)
  end

  def two(rows)
    rows.reject { |row| row.blank? || row.length < 9 }.map(&:title)
  end
end
